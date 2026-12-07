//! Counts terminal dispatch and member outcomes without sampled traces.

use rustaxa_consensus::{
    consensus_application::TransactionPacketIngressReport,
    transaction::queue::TransactionQueueInsertStatus,
};
use rustaxa_network::{packet::PacketType, telemetry::PacketOutcome};

use super::PACKET_KINDS;

const OUTCOME_COUNT: usize = PacketOutcome::all().len();

/// Cumulative native transaction member outcomes.
#[derive(Clone, Copy, Debug, Default)]
pub struct TransactionMemberOutcomes {
    /// Members that caused a new transaction observation.
    pub new: u64,
    /// Members already known to the native queue.
    pub known: u64,
    /// Members with another native admission result.
    pub other: u64,
}

/// Terminal native dispatch outcomes indexed by wire packet kind and decision.
#[derive(Clone, Copy, Debug)]
pub struct TerminalOutcomes {
    counts: [[u64; OUTCOME_COUNT]; PACKET_KINDS],
    pub(super) transaction_members: TransactionMemberOutcomes,
    pub(in crate::production_owner::socket_host) dag_source_active: bool,
    pub(in crate::production_owner::socket_host) dag_source_known_effects: u64,
}

impl Default for TerminalOutcomes {
    fn default() -> Self {
        Self {
            counts: [[0; OUTCOME_COUNT]; PACKET_KINDS],
            transaction_members: TransactionMemberOutcomes::default(),
            dag_source_active: false,
            dag_source_known_effects: 0,
        }
    }
}

impl TerminalOutcomes {
    /// Returns the cumulative count for one packet kind and terminal decision.
    pub fn terminal(&self, kind: PacketType, outcome: PacketOutcome) -> u64 {
        self.counts
            .get(usize::from(u8::from(kind)))
            .map_or(0, |counts| counts[outcome as usize])
    }

    pub(in crate::production_owner::socket_host) fn record(
        &mut self,
        kind: PacketType,
        outcome: PacketOutcome,
    ) {
        if let Some(counts) = self.counts.get_mut(usize::from(u8::from(kind))) {
            counts[outcome as usize] += 1;
        }
    }

    pub(in crate::production_owner::socket_host) fn record_transaction_members(
        &mut self,
        members: &[TransactionPacketIngressReport],
    ) {
        for member in members {
            if member.observe_transaction {
                self.transaction_members.new += 1;
            } else if member.submission.queue_status == Some(TransactionQueueInsertStatus::Known) {
                self.transaction_members.known += 1;
            } else {
                self.transaction_members.other += 1;
            }
        }
    }
}
