//! Admits decoded packets into the native host queue.

use bytes::Bytes;

use crate::{telemetry::PacketOutcome, transport::Message};

use super::*;

impl SocketHost {
    pub(super) fn session_ingress(&self, peer: PeerRef, lane: u32) -> SessionIngress {
        SessionIngress {
            peer,
            lane,
            alive: Arc::new(AtomicBool::new(true)),
            ready: Arc::new(AtomicBool::new(false)),
            fault_due: Arc::new(AtomicBool::new(false)),
            pong_due: Arc::new(AtomicBool::new(false)),
            registry: self.registry.clone(),
            deep_sync: self.deep_sync.clone(),
            pressure: self.pressure.clone(),
            processing: Arc::new(Processing::default()),
            packets: self.packets.clone(),
            packet_collector: self.packet_collector.clone(),
            wake: self.wake.clone(),
        }
    }
}

pub(super) struct SessionIngress {
    pub(super) peer: PeerRef,
    lane: u32,
    pub(super) alive: Arc<AtomicBool>,
    pub(super) ready: Arc<AtomicBool>,
    pub(super) fault_due: Arc<AtomicBool>,
    pub(super) pong_due: Arc<AtomicBool>,
    registry: Arc<PeerRegistry>,
    deep_sync: Arc<AtomicBool>,
    pressure: Arc<Pressure>,
    pub(super) processing: Arc<Processing>,
    packets: Arc<PacketQueue>,
    packet_collector: Option<Arc<PacketCollector>>,
    pub(super) wake: SyncSender<()>,
}

pub(super) enum IngressFault {
    PendingTraffic,
    OversizedControl,
    QueuePressure,
}

pub(super) enum IngressAdmission {
    Queued,
    Ignored,
    Rejected {
        #[cfg(feature = "packet_pipeline_bench")]
        outcome: PacketOutcome,
        fault: Option<IngressFault>,
    },
}

impl IngressAdmission {
    fn rejected(_outcome: PacketOutcome, fault: Option<IngressFault>) -> Self {
        Self::Rejected {
            #[cfg(feature = "packet_pipeline_bench")]
            outcome: _outcome,
            fault,
        }
    }
}

impl SessionIngress {
    pub(super) fn run(self, mut reader: SessionReader) -> Option<(SessionReader, IngressFault)> {
        let fault = self.receive(&mut reader);
        if fault.is_some() {
            self.fault_due.store(true, Ordering::Release);
        } else {
            self.alive.store(false, Ordering::Release);
        }
        let _ = self.wake.try_send(());
        fault.map(|fault| (reader, fault))
    }

    fn receive(&self, reader: &mut SessionReader) -> Option<IngressFault> {
        while self.alive.load(Ordering::Acquire) {
            let message = match reader.receive() {
                Ok((message, _)) => message,
                Err(error) => {
                    if self.alive.load(Ordering::Acquire) {
                        log_disconnect(&self.peer, "receive_failed", None, Some(&error));
                    }
                    break;
                }
            };
            match message {
                Message::Packet {
                    packet_type,
                    payload,
                } => {
                    match self.admit(packet_type, payload) {
                        IngressAdmission::Queued => {}
                        IngressAdmission::Ignored
                        | IngressAdmission::Rejected { fault: None, .. } => continue,
                        IngressAdmission::Rejected {
                            fault: Some(fault), ..
                        } => {
                            return Some(fault);
                        }
                    }
                    if packet_type == PacketType::StatusPacket
                        && !self.ready.load(Ordering::Acquire)
                    {
                        let _ = self.wake.try_send(());
                        // Keep later frames on the socket until the consumer validates Status.
                        while self.alive.load(Ordering::Acquire)
                            && !self.ready.load(Ordering::Acquire)
                        {
                            thread::park_timeout(POLL_INTERVAL);
                        }
                    }
                }
                Message::Ping => self.pong_due.store(true, Ordering::Release),
                Message::Pong => continue,
                Message::Disconnect { reason } => {
                    log_disconnect(&self.peer, "remote_disconnect", Some(reason), None);
                    break;
                }
            }
            let _ = self.wake.try_send(());
        }
        None
    }

    pub(super) fn admit(&self, packet_type: PacketType, payload: Bytes) -> IngressAdmission {
        if packet_type.is_priority_marker() {
            return IngressAdmission::Ignored;
        }
        let source = PacketSource {
            peer: self.peer.clone(),
            capability_version: self.lane,
            packet_type,
            packet_id: 0,
        };
        let collector = self.packet_collector.as_ref();
        let capture = collector.and_then(|collector| collector.receive(&source));
        let reject = |capture: Option<crate::telemetry::PacketCapture>, outcome, fault| {
            if let Some(collector) = collector {
                collector.outcome(&source, outcome);
            }
            if let Some(capture) = capture {
                capture.reject(outcome);
            }
            IngressAdmission::rejected(outcome, fault)
        };
        if !self
            .registry
            .accepts(&self.peer, packet_type)
            .unwrap_or(false)
        {
            return reject(
                capture,
                PacketOutcome::ReaderSession,
                Some(IngressFault::PendingTraffic),
            );
        }
        if self.deep_sync.load(Ordering::Acquire) && !packet_type.allowed_during_deep_sync() {
            return reject(capture, PacketOutcome::ReaderDeepSync, None);
        }
        if self
            .pressure
            .reject(self.lane, self.packets.len(), &self.processing)
        {
            return reject(
                capture,
                PacketOutcome::ReaderPressure,
                Some(IngressFault::QueuePressure),
            );
        }
        if queue::fixed_width_control(packet_type) && payload.len() > queue::CONTROL_BYTES {
            return reject(
                capture,
                PacketOutcome::OversizedControl,
                Some(IngressFault::OversizedControl),
            );
        }
        if self
            .packets
            .push_observed(source, payload, collector.map(Arc::as_ref), capture)
            .is_err()
        {
            return IngressAdmission::rejected(
                PacketOutcome::QueueRejected,
                Some(IngressFault::QueuePressure),
            );
        }
        IngressAdmission::Queued
    }
}
