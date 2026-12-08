//! Measures packet reservations and their scheduler outcomes.

use std::time::Instant;

use rustaxa_types::validator_signals::network::{
    PACKET_RESIDENCE, PacketClass, QueueOutcome, queue_event, sample_packet,
};

use super::PacketOutcome;
use crate::packet::PacketType;

/// Tracks one reservation through the scheduler until its terminal decision.
pub struct PacketDispatch {
    class: PacketClass,
    queued: Option<Instant>,
    finished: bool,
}

impl PacketDispatch {
    pub(crate) fn enqueue(kind: PacketType, packet_id: u64) -> Self {
        let class = packet_class(kind);
        queue_event(class, QueueOutcome::Enqueued);
        Self {
            class,
            queued: sample_packet(packet_id).then(Instant::now),
            finished: false,
        }
    }

    pub(crate) fn dequeue(&self, priority: usize) {
        queue_event(self.class, QueueOutcome::Dispatched);
        if let Some(queued) = self.queued {
            PACKET_RESIDENCE.observe(priority, queued.elapsed());
        }
    }

    /// Records one terminal scheduler outcome.
    pub fn finish(mut self, outcome: PacketOutcome) {
        let outcome = match outcome {
            PacketOutcome::DispatchDeepSync => QueueOutcome::DeepSync,
            PacketOutcome::DispatchSession => QueueOutcome::Session,
            PacketOutcome::DispatchQueryError => QueueOutcome::QueryError,
            PacketOutcome::PayloadError => QueueOutcome::PayloadError,
            PacketOutcome::HandlerError => QueueOutcome::HandlerError,
            PacketOutcome::Unsupported => QueueOutcome::Unsupported,
            PacketOutcome::StatusRejected => QueueOutcome::StatusRejected,
            PacketOutcome::DomainAccepted => QueueOutcome::Accepted,
            PacketOutcome::DomainIgnored => QueueOutcome::Ignored,
            PacketOutcome::DomainMalformed => QueueOutcome::Malformed,
            PacketOutcome::DomainRejected => QueueOutcome::Rejected,
            PacketOutcome::DomainSyncRequested => QueueOutcome::SyncRequested,
            PacketOutcome::DomainSyncComplete => QueueOutcome::SyncComplete,
            PacketOutcome::DomainSyncStopped => QueueOutcome::SyncStopped,
            PacketOutcome::DomainDuplicate => QueueOutcome::Duplicate,
            PacketOutcome::DomainError => QueueOutcome::DomainError,
            _ => QueueOutcome::Cancelled,
        };
        queue_event(self.class, outcome);
        self.finished = true;
    }
}

impl Drop for PacketDispatch {
    fn drop(&mut self) {
        if !self.finished {
            queue_event(self.class, QueueOutcome::Cancelled);
        }
    }
}

/// Maps a wire packet kind to its fixed metrics label.
pub fn packet_class(kind: PacketType) -> PacketClass {
    match kind {
        PacketType::VotePacket => PacketClass::Vote,
        PacketType::GetNextVotesSyncPacket => PacketClass::VoteRequest,
        PacketType::VotesBundlePacket => PacketClass::Votes,
        PacketType::DagBlockPacket => PacketClass::DagBlock,
        PacketType::DagSyncPacket => PacketClass::DagSync,
        PacketType::TransactionPacket => PacketClass::Transaction,
        PacketType::StatusPacket => PacketClass::Status,
        PacketType::GetPbftSyncPacket => PacketClass::PbftSyncRequest,
        PacketType::PbftSyncPacket => PacketClass::PbftSync,
        PacketType::GetDagSyncPacket => PacketClass::DagSyncRequest,
        PacketType::PillarVotePacket => PacketClass::PillarVote,
        PacketType::GetPillarVotesBundlePacket => PacketClass::PillarVotesRequest,
        PacketType::PillarVotesBundlePacket => PacketClass::PillarVotes,
        PacketType::PbftBlocksBundlePacket => PacketClass::PbftBlocks,
        _ => PacketClass::Other,
    }
}
