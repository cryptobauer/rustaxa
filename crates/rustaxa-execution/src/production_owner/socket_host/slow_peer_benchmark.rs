//! Records native effect timestamps for the authenticated slow-peer fixture.

use rustaxa_consensus::network::service::{NETWORK_EFFECT_KIND_SEND_PACKET, NetworkEffect};

use super::*;

impl ProductionApplication {
    /// Sends a benchmark vote through the synchronous proposal lease.
    pub fn send_benchmark_vote(
        &self,
        host: &ProductionNetworkHost,
        vote: &GossipVoteRequest,
    ) -> Result<ConsensusTransportReport> {
        self.inner
            .application
            .with_benchmark_vote_egress(vote, || host.gossip_vote(vote))
    }

    /// Returns pending and outstanding native effects for this application.
    pub fn benchmark_effect_counts(&self) -> Result<(usize, usize)> {
        self.inner.application.benchmark_effect_counts()
    }

    /// Stages benchmark-only period data in a temporary application.
    pub fn stage_benchmark_sync_data(&self, period_data: &[u8]) -> Result<()> {
        self.inner
            .application
            .stage_benchmark_sync_data(period_data)
    }
}

impl ProductionNetworkHost {
    /// Starts recording delivered vote and sync packet effects for this host.
    pub fn trace_benchmark_writes(&self) -> Result<Arc<WriteTrace>> {
        let trace = Arc::new(WriteTrace::default());
        self.with_worker(|worker| {
            ensure!(
                worker.slow_peer_trace.is_none(),
                "Write trace already active"
            );
            worker.slow_peer_trace = Some(trace.clone());
            Ok(())
        })?;
        Ok(trace)
    }

    /// Returns the remaining packet reservations in this host.
    pub fn benchmark_packet_reservations(&self) -> Result<(usize, usize)> {
        self.with_worker(|worker| {
            Ok((
                worker.socket.benchmark_retained_slots(),
                worker.socket.benchmark_retained_bytes(),
            ))
        })
    }
}

/// Per-host record of sends with an accepted native effect acknowledgment.
#[derive(Default)]
pub struct WriteTrace {
    samples: Mutex<Vec<WriteSample>>,
    shutdown_usage: Mutex<Option<DeferredUsage>>,
}

/// Deferred work still retained at scheduler shutdown.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DeferredUsage {
    /// The count and charged bytes of sync responses.
    pub responses: (usize, usize),
    /// The count and charged bytes of socket writes.
    pub socket_writes: (usize, usize),
    /// The count and charged bytes of retained relay sends.
    pub relays: (usize, usize),
}

impl WriteTrace {
    /// Returns the final deferred work counts after scheduler shutdown.
    pub fn shutdown_usage(&self) -> Option<DeferredUsage> {
        *self
            .shutdown_usage
            .lock()
            .expect("Write trace shutdown mutex")
    }

    pub(super) fn record_shutdown(&self, usage: DeferredUsage) {
        *self
            .shutdown_usage
            .lock()
            .expect("Write trace shutdown mutex") = Some(usage);
    }

    /// Takes the recorded samples.
    pub fn take(&self) -> Vec<WriteSample> {
        std::mem::take(&mut *self.samples.lock().expect("Write trace mutex"))
    }

    pub(super) fn start(&self, effect: &NetworkEffect) -> Option<WriteStart> {
        if effect.kind != NETWORK_EFFECT_KIND_SEND_PACKET {
            return None;
        }
        let packet = PacketType::try_from(u8::try_from(effect.packet_kind).ok()?).ok()?;
        if !matches!(packet, PacketType::VotePacket | PacketType::PbftSyncPacket) {
            return None;
        }
        Some(WriteStart {
            packet,
            source_id: effect.source_payload_id,
            effect_id: effect.effect_id,
            target: NodeId::new(effect.peer_id),
            object_hash: effect.object_hash,
            bytes: effect.payload_bytes.len(),
            started: Instant::now(),
        })
    }

    pub(super) fn acknowledge(&self, writes: Vec<CompletedWrite>) {
        if writes.is_empty() {
            return;
        }
        let acknowledged = Instant::now();
        self.samples
            .lock()
            .expect("Write trace mutex")
            .extend(writes.into_iter().map(|write| WriteSample {
                write,
                acknowledged,
            }));
    }
}

/// Entry into the effect executor for a selected packet.
pub struct WriteStart {
    /// Packet kind.
    pub packet: PacketType,
    /// Input packet ID.
    pub source_id: u64,
    /// Native output effect ID.
    pub effect_id: u64,
    /// Target peer identity.
    pub target: NodeId,
    /// Canonical PBFT vote hash, or zero for a sync payload.
    pub object_hash: [u8; 32],
    /// Payload length before transport framing.
    pub bytes: usize,
    /// Time immediately before executing the write effect.
    pub started: Instant,
}

impl WriteStart {
    pub(super) fn complete(self, succeeded: bool) -> CompletedWrite {
        let started = self.started;
        self.complete_at(started, Instant::now(), succeeded)
    }

    pub(super) fn complete_at(
        mut self,
        started: Instant,
        completed: Instant,
        succeeded: bool,
    ) -> CompletedWrite {
        self.started = started;
        CompletedWrite {
            start: self,
            completed,
            succeeded,
        }
    }
}

/// Return from the synchronous executor.
pub struct CompletedWrite {
    /// Start of the effect.
    pub start: WriteStart,
    /// Time the executor returned from the local write.
    pub completed: Instant,
    /// Whether the execution result reported success.
    pub succeeded: bool,
}

/// Completion of the write and native acknowledgment.
pub struct WriteSample {
    /// Completed write.
    pub write: CompletedWrite,
    /// Time just after native acknowledgment and status checks.
    pub acknowledged: Instant,
}
