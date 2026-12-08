//! Records decisions at the scheduler, native owner and exact send boundaries.

use rustaxa_consensus::network::service::*;
use rustaxa_network::telemetry::{
    PacketCapture, PacketDispatch, PacketObjectReference, PacketOutcome,
};
use rustaxa_network::transport::PacketWriteOutcome;

use rustaxa_types::validator_signals::network::RelayTiming;

use super::*;

#[derive(Default)]
pub(super) struct DispatchObservation {
    pub(super) capture: Option<Box<PacketCapture>>,
    pub(super) signal: Option<PacketDispatch>,
    pub(super) source: Option<(SessionId, u64)>,
    disconnect_requested: bool,
    related_egress: Option<u64>,
    pub(super) outcome: Option<PacketOutcome>,
    pub(super) dispatch: Option<usize>,
    pub(super) handler: Option<usize>,
    pub(super) relay: Option<usize>,
    pub(super) effects: Option<usize>,
}

impl Worker {
    pub(super) fn observe_packet_outcome(&mut self, outcome: PacketOutcome) {
        self.packet_observation.outcome = Some(outcome);
    }

    pub(super) fn observe_native_decision(&mut self, status: u8) {
        let outcome = match status {
            NETWORK_INGRESS_STATUS_ACCEPTED => PacketOutcome::DomainAccepted,
            // The PBFT sync malformed-request status uses the same code.
            NETWORK_INGRESS_STATUS_MALFORMED_PACKET
            | NETWORK_INGRESS_STATUS_DAG_SYNC_REQUEST_MALFORMED
            | NETWORK_INGRESS_STATUS_DAG_PACKET_MALFORMED
            | NETWORK_INGRESS_STATUS_PBFT_BLOCKS_BUNDLE_MALFORMED
            | NETWORK_INGRESS_STATUS_TRANSACTION_PACKET_MALFORMED => PacketOutcome::DomainMalformed,
            NETWORK_INGRESS_STATUS_DAG_BLOCK_SYNC_REQUESTED
            | NETWORK_INGRESS_STATUS_DAG_SYNC_PERIOD_AHEAD => PacketOutcome::DomainSyncRequested,
            NETWORK_INGRESS_STATUS_PBFT_SYNC_DUPLICATE_BLOCK => PacketOutcome::DomainDuplicate,
            NETWORK_INGRESS_STATUS_PBFT_SYNC_COMPLETE => PacketOutcome::DomainSyncComplete,
            NETWORK_INGRESS_STATUS_LOCAL_LOOKUP_FAILED
            | NETWORK_INGRESS_STATUS_INVALID_NATIVE_RESULT => PacketOutcome::DomainError,
            NETWORK_INGRESS_STATUS_NEXT_VOTES_PERIOD_MISMATCH
            | NETWORK_INGRESS_STATUS_NEXT_VOTES_NO_PREVIOUS_ROUND
            | NETWORK_INGRESS_STATUS_NEXT_VOTES_PEER_ROUND_AHEAD
            | NETWORK_INGRESS_STATUS_PILLAR_VOTES_INACTIVE
            | NETWORK_INGRESS_STATUS_PILLAR_VOTES_NO_DATA
            | NETWORK_INGRESS_STATUS_DAG_SYNC_REQUEST_THROTTLED
            | NETWORK_INGRESS_STATUS_DAG_BLOCK_IGNORED
            | NETWORK_INGRESS_STATUS_DAG_SYNC_LOCAL_STALE => PacketOutcome::DomainIgnored,
            _ => PacketOutcome::DomainRejected,
        };
        self.observe_packet_outcome(outcome);
    }

    pub(super) fn start_packet_stage(
        &mut self,
        from: &'static str,
        to: &'static str,
        parent: Option<usize>,
    ) -> Option<usize> {
        self.packet_observation.start_stage(from, to, parent)
    }

    pub(super) fn end_packet_stage(&mut self, index: Option<usize>, decision: &'static str) {
        self.packet_observation.end_stage(index, decision);
    }

    pub(super) fn finish_packet_observation(
        &mut self,
        source: &PacketSource,
        outcome: PacketOutcome,
    ) {
        #[cfg(feature = "packet_pipeline_bench")]
        if let Some(outcomes) = self.benchmark_outcomes.as_mut() {
            outcomes.record(source.packet_type, outcome);
        }
        if let Some(collector) = &self.observers.packets {
            if let Some(domain) = self
                .packet_observation
                .outcome
                .filter(|domain| *domain != outcome)
            {
                collector.outcome(source, domain);
            }
            collector.outcome(source, outcome);
            if self.packet_observation.disconnect_requested {
                collector.outcome(source, PacketOutcome::SessionDisconnectRequested);
            }
        }
        let observation = std::mem::take(&mut self.packet_observation);
        if let Some(signal) = observation.signal {
            signal.finish(outcome);
        }
        if let Some(mut capture) = observation.capture {
            if let Some(index) = observation.dispatch {
                capture.end_stage(index, outcome.label());
            }
            capture.finish(outcome);
        }
    }

    pub(super) fn disconnect_packet_peer(&mut self, peer: &PeerRef, reason: u8) {
        let stage = if self
            .packet_observation
            .source
            .is_some_and(|(session, _)| session == peer.session)
        {
            self.packet_observation.disconnect_requested = true;
            let (from, parent) = if let Some(effect) = self.packet_observation.effects {
                ("native_effects", Some(effect))
            } else if let Some(handler) = self.packet_observation.handler {
                ("native_handler", Some(handler))
            } else {
                ("dispatcher", self.packet_observation.dispatch)
            };
            self.start_packet_stage(from, "socket_session", parent)
        } else {
            None
        };
        self.socket.disconnect(peer, reason);
        self.end_packet_stage(stage, PacketOutcome::SessionDisconnectRequested.label());
    }

    pub(super) fn send_packet_observed(
        &mut self,
        source_id: u64,
        peer: &PeerRef,
        kind: PacketType,
        payload: &[u8],
    ) -> Result<()> {
        self.send_packet_with_relay_timing(source_id, peer, kind, payload, None)
    }

    pub(super) fn send_packet_with_relay_timing(
        &mut self,
        source_id: u64,
        peer: &PeerRef,
        kind: PacketType,
        payload: &[u8],
        relay: Option<RelayTiming>,
    ) -> Result<()> {
        self.finish_sync_to_peer(peer)?;
        self.packet_observation.send_with_relay_timing(
            &mut self.socket,
            source_id,
            peer,
            kind,
            payload,
            relay,
        )
    }
}

impl DispatchObservation {
    pub(super) fn capture_for(&mut self, source: &PacketSource) -> Option<&mut PacketCapture> {
        self.capture
            .as_deref_mut()
            .filter(|capture| capture.matches_source(source))
    }

    pub(super) fn pbft_observer(
        &mut self,
        source: &PacketSource,
    ) -> Option<impl FnMut(u64, [u8; 32]) + '_> {
        let capture = self.capture_for(source)?;
        Some(move |period, hash| {
            if hash != [0; 32] {
                capture.record_reference(PacketObjectReference::Pbft { period, hash });
            }
        })
    }

    fn start_stage(
        &mut self,
        from: &'static str,
        to: &'static str,
        parent: Option<usize>,
    ) -> Option<usize> {
        self.capture
            .as_mut()?
            .stage(from, to, "started", Instant::now(), parent)
    }

    fn end_stage(&mut self, index: Option<usize>, decision: &'static str) {
        if let (Some(capture), Some(index)) = (&mut self.capture, index) {
            capture.end_stage(index, decision);
        }
    }

    pub(super) fn send(
        &mut self,
        socket: &mut SocketHost,
        source_id: u64,
        peer: &PeerRef,
        kind: PacketType,
        payload: &[u8],
    ) -> Result<()> {
        self.send_with_relay_timing(socket, source_id, peer, kind, payload, None)
    }

    fn send_with_relay_timing(
        &mut self,
        socket: &mut SocketHost,
        source_id: u64,
        peer: &PeerRef,
        kind: PacketType,
        payload: &[u8],
        relay: Option<RelayTiming>,
    ) -> Result<()> {
        let stage = self.start_send(source_id, peer, kind);
        let (outcome, result) = socket.send_observed_with_status(peer, kind, payload, relay);
        let Some(stage) = stage else {
            return result;
        };
        let decision = match outcome {
            Some(PacketWriteOutcome::Written) => "socket_write_succeeded",
            Some(PacketWriteOutcome::Failed) => "socket_write_failed",
            Some(PacketWriteOutcome::Rejected) => "socket_write_rejected",
            #[cfg(feature = "packet_pipeline_bench")]
            Some(PacketWriteOutcome::MemoryAccepted) => "memory_write_accepted",
            #[cfg(feature = "packet_pipeline_bench")]
            Some(PacketWriteOutcome::MemoryFailed) => "memory_write_failed",
            None => "socket_destination_expired",
        };
        self.end_stage(Some(stage), decision);
        result
    }

    pub(super) fn expired_send(&mut self, source_id: u64, peer: &PeerRef, kind: PacketType) {
        let stage = self.start_send(source_id, peer, kind);
        self.end_stage(stage, "socket_destination_expired");
    }

    pub(super) fn correlate_egress(&mut self, egress_id: u64, source_id: Option<u64>) {
        self.related_egress = self
            .capture
            .as_ref()
            .filter(|capture| Some(capture.packet_id()) == source_id)
            .map(|_| egress_id);
    }

    pub(super) fn clear_egress_correlation(&mut self) {
        self.related_egress = None;
    }

    fn start_send(&mut self, source_id: u64, peer: &PeerRef, kind: PacketType) -> Option<usize> {
        if self.capture.as_ref()?.packet_id() != source_id && self.related_egress != Some(source_id)
        {
            return None;
        }
        let (from, parent) = if let Some(effects) = self.effects {
            ("native_effects", Some(effects))
        } else {
            ("native_handler", self.handler)
        };
        let stage = self.start_stage(from, "socket_writer", parent)?;
        self.capture.as_mut()?.record_destination(stage, kind, peer);
        Some(stage)
    }
}
