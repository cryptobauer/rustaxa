//! Collects vote admission results for the transport host in packet order.

use super::{
    NetworkIngressDecision, NetworkPbftVoteAdmissionOutcome, NetworkPillarVoteAdmissionOutcome,
    pillar_vote_packets::NETWORK_INGRESS_STATUS_PILLAR_VOTE_INVALID_RLP,
};
use crate::SlashingTransactionEffect;

/// Terminal result of a PBFT or pillar vote packet. Each routed member counts once.
/// The first routing error selects the status and error code. A malformed pillar
/// member marks the peer malicious even after an earlier error.
#[derive(Debug, Default, Eq, PartialEq)]
pub struct NetworkVotePacketReport {
    pub status: u8,
    pub error_code: String,
    pub malicious: bool,
    pub queued_effect_count: u32,
    pub accepted_count: usize,
    pub duplicate_count: usize,
    pub rejected_count: usize,
    /// Peer height attached to a single PBFT vote with a proposed block.
    pub peer_pbft_chain_size: Option<u64>,
    /// Original packet for an accepted single vote, or a PBFT bundle of votes selected for relay.
    pub egress_payload_bytes: Vec<u8>,
    /// Transaction submissions in admission order, including non-executable statuses.
    pub slashing_transactions: Vec<SlashingTransactionEffect>,
}

impl NetworkVotePacketReport {
    pub(super) fn from_pbft(
        members: impl IntoIterator<Item = NetworkPbftVoteAdmissionOutcome>,
        peer_pbft_chain_size: Option<u64>,
        egress_payload_bytes: Vec<u8>,
    ) -> Self {
        let mut report = Self {
            peer_pbft_chain_size,
            egress_payload_bytes,
            ..Self::default()
        };
        for member in members {
            let mut facts = Default::default();
            if let Some(admission) = member.admission {
                facts = admission.transport_facts();
                if let Some(effect) = admission.slashing_transaction_effect {
                    report.slashing_transactions.push(effect);
                }
            }
            report.record_member(member.decision, facts.accepted, facts.already_present);
        }
        report
    }

    pub(super) fn from_pillar(members: Vec<NetworkPillarVoteAdmissionOutcome>) -> Self {
        let mut report = Self::default();
        for member in members {
            let (accepted, duplicate) = member.admission.map_or((false, false), |admission| {
                (admission.accepted, admission.duplicate)
            });
            report.malicious |=
                member.decision.status == NETWORK_INGRESS_STATUS_PILLAR_VOTE_INVALID_RLP;
            report.record_member(member.decision, accepted, duplicate);
        }
        report
    }

    fn record_member(&mut self, decision: NetworkIngressDecision, accepted: bool, duplicate: bool) {
        self.queued_effect_count += decision.queued_effect_count;
        if self.status == 0 && decision.status != 0 {
            self.status = decision.status;
            self.error_code = decision.error_code;
        }
        if accepted {
            self.accepted_count += 1;
        } else if duplicate {
            self.duplicate_count += 1;
        } else {
            self.rejected_count += 1;
        }
    }
}
