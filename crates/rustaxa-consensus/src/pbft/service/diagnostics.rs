//! Reports the live manager cursor, verified vote weights and local voting decisions.

use super::*;
use crate::pbft_manager::PbftManagerRuntimeStateCode;
use crate::verified_votes::VerifiedVotes;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VoteQuorumStatus {
    pub weight: u64,
    pub threshold: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ValidatorRoundStatus {
    pub period: u64,
    pub round: u64,
    pub step: u64,
    pub phase: &'static str,
    pub soft: VoteQuorumStatus,
    pub cert: VoteQuorumStatus,
    pub next_value: Option<VoteQuorumStatus>,
    pub next_null: Option<VoteQuorumStatus>,
    pub next_step_threshold: Option<u64>,
    pub network_next_step: Option<u64>,
    pub next_round: Option<ValidatorNextRoundStatus>,
    pub soft_marker: Option<&'static str>,
    pub cert_marker: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ValidatorNextRoundStatus {
    pub target_round: u64,
    pub source_round: u64,
    pub source_step: u64,
    pub source: &'static str,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ValidatorVoteOutcomes {
    /// Propose, soft, cert and next by selection outcome in declaration order.
    pub selection: [[u64; 5]; 4],
    /// New, retained and scheduled by accepted and failed handoffs.
    pub handoff: [[u64; 2]; 3],
}

#[derive(Clone, Copy)]
pub(crate) enum VoteSelectionOutcome {
    Selected,
    ZeroWeight,
    ZeroStake,
    ZeroTotal,
    Unavailable,
}

#[derive(Clone, Copy)]
pub(crate) enum VoteHandoffSource {
    New,
    Retained,
    Scheduled,
}

#[derive(Default)]
pub(super) struct VoteOutcomeCounters {
    selection: [[AtomicU64; 5]; 4],
    handoff: [[AtomicU64; 2]; 3],
}

impl PbftService {
    pub(crate) fn validator_round_status(&self) -> Result<ValidatorRoundStatus> {
        // The lifecycle writer takes the vote lock before the manager lock.
        let votes = self.verified_votes().lock()?;
        let manager = self.manager_snapshot();
        let (period, round, step) = (manager.period, manager.round, manager.step);
        let quorum = |kind: PbftVoteType| {
            let (value, _) = votes
                .verified_votes()
                .step_weights(period, round, kind as u64);
            VoteQuorumStatus {
                weight: value,
                threshold: votes.cached_quorum(period, kind),
            }
        };
        let next = (step >= 4).then(|| {
            let (value, null) = votes.verified_votes().step_weights(period, round, step);
            let threshold = votes.cached_quorum(period, PbftVoteType::Next);
            (
                VoteQuorumStatus {
                    weight: value,
                    threshold,
                },
                VoteQuorumStatus {
                    weight: null,
                    threshold,
                },
            )
        });
        use PbftManagerRuntimeStateCode::*;
        let phase = match manager.state {
            ValueProposal => "value_proposal",
            Filter => "filter",
            Certify => "certify",
            Finish => "finish",
            FinishPolling => "finish_polling",
            Unknown => "unknown",
        };
        let index = votes.verified_votes();
        let marker = |kind| {
            index
                .get_two_t_plus_one_voted_block(period, round, kind)
                .map(|block| {
                    if block.hash.is_zero() {
                        "null"
                    } else {
                        "candidate"
                    }
                })
        };
        let next_round =
            index
                .observed_next_round(period, round)
                .map(|decision| ValidatorNextRoundStatus {
                    target_round: decision.new_round,
                    source_round: decision.source_round,
                    source_step: decision.step,
                    source: if decision.source_kind == TwoTPlusOneVotedBlockType::NextVotedBlock {
                        "next_value"
                    } else {
                        "next_null"
                    },
                });
        Ok(ValidatorRoundStatus {
            network_next_step: index
                .network_t_plus_one_step(period, round)
                .filter(|step| *step > 0),
            next_round,
            soft_marker: marker(TwoTPlusOneVotedBlockType::SoftVotedBlock),
            cert_marker: marker(TwoTPlusOneVotedBlockType::CertVotedBlock),
            period,
            round,
            step,
            phase,
            soft: quorum(PbftVoteType::Soft),
            cert: quorum(PbftVoteType::Cert),
            next_value: next.map(|(value, _)| value),
            next_null: next.map(|(_, null)| null),
            next_step_threshold: next
                .and_then(|(value, _)| value.threshold)
                .map(VerifiedVotes::next_step_threshold),
        })
    }

    pub(crate) fn record_selection(&self, kind: PbftVoteType, outcome: VoteSelectionOutcome) {
        if let Some(counters) = self.local_vote_counters.get()
            && kind != PbftVoteType::Invalid
        {
            counters.outcomes.selection[kind as usize - 1][outcome as usize]
                .fetch_add(1, Ordering::Relaxed);
        }
    }

    pub(crate) fn record_vote_handoff(&self, source: VoteHandoffSource, accepted: bool) {
        if let Some(counters) = self.local_vote_counters.get() {
            counters.outcomes.handoff[source as usize][usize::from(!accepted)]
                .fetch_add(1, Ordering::Relaxed);
        }
    }

    pub(crate) fn validator_vote_outcomes(&self) -> ValidatorVoteOutcomes {
        let Some(counters) = self.local_vote_counters.get() else {
            return ValidatorVoteOutcomes::default();
        };
        ValidatorVoteOutcomes {
            selection: counters
                .outcomes
                .selection
                .each_ref()
                .map(|row| row.each_ref().map(|count| count.load(Ordering::Relaxed))),
            handoff: counters
                .outcomes
                .handoff
                .each_ref()
                .map(|row| row.each_ref().map(|count| count.load(Ordering::Relaxed))),
        }
    }
}
