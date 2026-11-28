//! Deterministic PBFT vote-progress protocol planning.
//!
//! This module models the business-logic boundary for the future PBFT
//! vote-progress pipeline. The planner receives one vote event's compact facts
//! plus an explicit context and returns a protocol plan. It does not own
//! long-lived vote state, mutate [`VerifiedVotes`], write storage, send network
//! messages, or spawn async work. Callers execute returned intents at the
//! boundary and may feed the resulting reports back into the planner.
//!
//! The current planner is intentionally staged because verified-vote insertion
//! is a real state mutation. A first call with no insert report returns a
//! `PendingVerifiedVoteInsert` plan carrying only insert-safe intents. After
//! the executor applies that intent to the Rust-backed verified-vote index, a
//! second call with the [`AddVerifiedVoteOutcome`] turns the mutation report
//! into durable reward-vote, slashing, gossip, and PBFT-progress intents.
//!
//! [`InsertVerifiedVote`]: PbftVoteProgressIntent::InsertVerifiedVote
//! [`VerifiedVotes`]: crate::verified_votes::VerifiedVotes

use ethereum_types::{H160, H256};

use crate::consensus_pipeline::{ConsensusEffect, ConsensusPlan, EventOrigin, PipelineKind};
use crate::verified_votes::{
    AddVerifiedVoteOutcome, PbftVoteType, ThresholdDecisionOutcome, VerifiedVote,
};

/// Stable identity for one PBFT vote.
///
/// This is a compact consensus identity, not a network packet identity. Future
/// ingress stages may derive it from canonical arena bytes without
/// materializing a C++ `PbftVote`.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PbftVoteIdentity {
    /// Canonical hash of the vote.
    pub vote_hash: H256,
    /// Hash of the PBFT block or null block value targeted by the vote.
    pub block_hash: H256,
    /// PBFT period carried by the vote.
    pub period: u64,
    /// PBFT round carried by the vote.
    pub round: u64,
    /// PBFT step carried by the vote.
    pub step: u64,
    /// Recovered voter address.
    pub voter: H160,
}

/// Plain fact bundle for one PBFT vote-progress planning pass.
///
/// All fields are caller-supplied facts. The planner does not recover
/// signatures, read FinalChain, calculate DPoS eligibility, or inspect network
/// packet objects in this slice.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PbftVoteProgressFact {
    /// Vote identity values.
    pub identity: PbftVoteIdentity,
    /// PBFT vote type.
    pub vote_type: PbftVoteType,
    /// DPoS vote weight supplied by validation.
    pub weight: u64,
    /// Whether the vote hash is already known to the peer/ingress layer.
    pub vote_already_known: bool,
    /// Whether ingress carried a proposed-block sidecar for a proposal vote.
    pub carries_proposed_block: bool,
    /// Whether validation accepted an old vote as an extra reward vote.
    pub valid_stale_reward_vote: bool,
}

/// Borrow-free context required by the PBFT vote-progress planner.
///
/// This is intentionally limited to scalar facts so it remains easy to supply
/// from C++ shims, future ring-buffer stages, or unit tests. Long-lived
/// verified-vote state stays outside the planner.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PbftVoteProgressContext {
    /// Current local PBFT period.
    pub current_period: u64,
    /// Current local PBFT round.
    pub current_round: u64,
    /// Maximum accepted future period skew for this planning pass.
    pub max_future_period_delta: u64,
    /// Optional 2t+1 threshold. `None` means threshold effects are not planned.
    pub two_t_plus_one_threshold: Option<u64>,
    /// If true, proposal votes must carry proposed-block sidecar bytes.
    pub require_proposed_block_sidecar: bool,
    /// If true, duplicate-vote conflicts should emit a slashing intent.
    pub slashing_enabled: bool,
}

/// Deterministic status for one PBFT vote-progress plan.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftVoteProgressStatus {
    /// Input passed prechecks and the executor should insert the verified vote.
    PendingVerifiedVoteInsert,
    /// Verified-vote insertion report was accepted with no threshold progress.
    Accepted,
    /// Verified-vote insertion report was accepted and threshold progress fired.
    AcceptedWithProgress,
    /// Vote was already known in the ingress or peer-known layer.
    AlreadyKnown,
    /// Verified-vote insertion reported the same vote hash already present.
    DuplicateVerifiedVote,
    /// Vote period is below current period and not a valid extra reward vote.
    RejectedStalePeriod,
    /// Vote period is above the allowed future skew.
    RejectedFuturePeriod,
    /// Input or executor report was invalid.
    RejectedInvalidVote,
    /// Proposal sidecar was required but absent.
    MissingProposedBlockSidecar,
    /// Duplicate voter-slot conflict was reported for slashing.
    ConflictingVote,
    /// Executor report did not match the vote transition being completed.
    RejectedExecutorReport,
}

impl PbftVoteProgressStatus {
    /// Stable numeric status for future bridge payloads and tests.
    #[must_use]
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::PendingVerifiedVoteInsert => 0,
            Self::Accepted => 1,
            Self::AcceptedWithProgress => 2,
            Self::AlreadyKnown => 3,
            Self::DuplicateVerifiedVote => 4,
            Self::RejectedStalePeriod => 5,
            Self::RejectedFuturePeriod => 6,
            Self::RejectedInvalidVote => 7,
            Self::MissingProposedBlockSidecar => 8,
            Self::ConflictingVote => 9,
            Self::RejectedExecutorReport => 10,
        }
    }
}

/// Domain-specific intent emitted by the PBFT vote-progress planner.
///
/// These intents stay typed in Rust so executors receive the identity needed to
/// apply each effect. Future CXX bridge payloads can flatten them into
/// `has_*` booleans and plain hash/address fields.
#[derive(Debug, Clone, Eq, PartialEq)]
pub enum PbftVoteProgressIntent {
    /// Mark this vote hash as known to the source peer.
    MarkKnown {
        /// Vote hash to mark.
        vote_hash: H256,
    },
    /// Insert one verified vote through the authoritative verified-vote index.
    InsertVerifiedVote {
        /// Vote payload to insert.
        vote: VerifiedVote,
        /// Threshold to apply with insertion, when available.
        two_t_plus_one_threshold: Option<u64>,
    },
    /// Request or retain proposed-block sidecar bytes before admitting a vote.
    RequestProposedBlockSidecar {
        /// PBFT block hash whose sidecar is required.
        block_hash: H256,
        /// Vote period that needs the sidecar.
        period: u64,
    },
    /// Persist this accepted stale cert vote as an extra reward vote.
    PersistExtraRewardVote {
        /// Vote hash to persist in the extra-reward-vote set.
        vote_hash: H256,
    },
    /// Submit duplicate-vote evidence through the slashing pipeline.
    ReportSlashing {
        /// Incoming vote hash that conflicted.
        incoming_vote_hash: H256,
        /// Existing conflicting vote hash selected by verified-vote insertion.
        conflicting_vote_hash: H256,
    },
    /// Gossip or rebroadcast this accepted vote.
    GossipVote {
        /// Vote hash to gossip.
        vote_hash: H256,
    },
    /// Persist the current-round `2t+1` vote bundle selected by threshold progress.
    PersistTwoTPlusOneVotes {
        /// Threshold family that reached `2t+1`.
        kind: crate::verified_votes::TwoTPlusOneVotedBlockType,
        /// PBFT period for the persisted bundle.
        period: u64,
        /// PBFT round for the persisted bundle.
        round: u64,
        /// PBFT step of the vote that triggered persistence.
        step: u64,
        /// Block hash selected by the threshold family.
        block_hash: H256,
    },
    /// Drive PBFT progress checks after t+1 or 2t+1 threshold progress.
    DrivePbftProgress {
        /// PBFT period whose vote state changed.
        period: u64,
        /// PBFT round whose vote state changed.
        round: u64,
    },
}

/// Deterministic plan/output of one PBFT vote-progress planning pass.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftVoteProgressPlan {
    /// Primary status.
    pub status: PbftVoteProgressStatus,
    /// Ordered protocol intents for boundary executors.
    pub intents: Vec<PbftVoteProgressIntent>,
    /// Verified-vote executor report consumed by this plan, when present.
    pub add_vote_outcome: Option<AddVerifiedVoteOutcome>,
    /// Threshold-driven protocol decision from the executor report, when any.
    pub threshold_decision: Option<ThresholdDecisionOutcome>,
    /// Conflicting vote hash for slashing review, when any.
    pub conflicting_vote_hash: Option<H256>,
}

impl PbftVoteProgressPlan {
    fn terminal(status: PbftVoteProgressStatus, intents: Vec<PbftVoteProgressIntent>) -> Self {
        Self {
            status,
            intents,
            add_vote_outcome: None,
            threshold_decision: None,
            conflicting_vote_hash: None,
        }
    }

    /// Projects this domain-specific plan into the provisional generic
    /// consensus pipeline envelope.
    ///
    /// The generic [`ConsensusPlan`] intentionally carries broad effects
    /// without PBFT payloads. Boundary executors should use `intents` for
    /// authoritative payloads and this projection only for pipeline-level
    /// scheduling/tests until production routing proves the final shape.
    #[must_use]
    pub fn to_consensus_plan(&self, origin: EventOrigin) -> ConsensusPlan {
        let effects = self
            .intents
            .iter()
            .map(|intent| match intent {
                PbftVoteProgressIntent::MarkKnown { .. } => ConsensusEffect::MarkKnown,
                PbftVoteProgressIntent::InsertVerifiedVote { .. } => ConsensusEffect::Admit,
                PbftVoteProgressIntent::RequestProposedBlockSidecar { .. } => {
                    ConsensusEffect::RequestSync
                }
                PbftVoteProgressIntent::PersistExtraRewardVote { .. } => ConsensusEffect::Admit,
                PbftVoteProgressIntent::ReportSlashing { .. } => ConsensusEffect::ReportMalicious,
                PbftVoteProgressIntent::GossipVote { .. } => ConsensusEffect::Gossip,
                PbftVoteProgressIntent::PersistTwoTPlusOneVotes { .. } => ConsensusEffect::Admit,
                PbftVoteProgressIntent::DrivePbftProgress { .. } => {
                    ConsensusEffect::DrivePbftProgress
                }
            })
            .collect();

        ConsensusPlan::new(PipelineKind::PbftVoteProgress, origin, effects)
    }

    /// Returns whether this plan contains an intent matching `predicate`.
    #[must_use]
    pub fn contains_intent(&self, predicate: impl Fn(&PbftVoteProgressIntent) -> bool) -> bool {
        self.intents.iter().any(predicate)
    }
}

/// Builds a deterministic, side-effect-free PBFT vote-progress plan.
///
/// Inputs:
/// - `fact`: compact facts for the vote being processed.
/// - `context`: scalar state view for the current planning pass.
/// - `add_vote_report`: optional report from applying a previously returned
///   verified-vote insertion intent.
///
/// Outputs:
/// - A terminal reject/known plan, a pending verified-vote insertion plan, or a
///   post-insertion plan with slashing/reward/gossip/progress intents.
///
/// Invariants and edge behavior:
/// - The planner never mutates the verified-vote index itself.
/// - Zero-weight votes are rejected before an insertion intent is emitted.
/// - Old votes are rejected unless validation marked them as extra reward
///   votes.
/// - Proposal votes can require proposed-block sidecar bytes.
/// - Insert reports that contain conflicts become slashing plans when slashing
///   reporting is enabled in the context.
#[must_use]
pub fn plan_pbft_vote_progress(
    fact: PbftVoteProgressFact,
    context: PbftVoteProgressContext,
    add_vote_report: Option<AddVerifiedVoteOutcome>,
) -> PbftVoteProgressPlan {
    if fact.vote_already_known {
        return PbftVoteProgressPlan::terminal(
            PbftVoteProgressStatus::AlreadyKnown,
            vec![PbftVoteProgressIntent::MarkKnown {
                vote_hash: fact.identity.vote_hash,
            }],
        );
    }

    let is_stale = fact.identity.period < context.current_period;
    if is_stale && !fact.valid_stale_reward_vote {
        return PbftVoteProgressPlan::terminal(
            PbftVoteProgressStatus::RejectedStalePeriod,
            Vec::new(),
        );
    }

    let future_limit = context
        .current_period
        .saturating_add(context.max_future_period_delta);
    if fact.identity.period > future_limit {
        return PbftVoteProgressPlan::terminal(
            PbftVoteProgressStatus::RejectedFuturePeriod,
            Vec::new(),
        );
    }

    if context.require_proposed_block_sidecar
        && fact.vote_type == PbftVoteType::Propose
        && !fact.carries_proposed_block
    {
        return PbftVoteProgressPlan::terminal(
            PbftVoteProgressStatus::MissingProposedBlockSidecar,
            vec![PbftVoteProgressIntent::RequestProposedBlockSidecar {
                block_hash: fact.identity.block_hash,
                period: fact.identity.period,
            }],
        );
    }

    let vote = match VerifiedVote::new(
        fact.identity.vote_hash,
        fact.identity.block_hash,
        fact.identity.voter,
        fact.identity.period,
        fact.identity.round,
        fact.identity.step,
        fact.vote_type,
        fact.weight,
    ) {
        Ok(vote) => vote,
        Err(_) => {
            return PbftVoteProgressPlan::terminal(
                PbftVoteProgressStatus::RejectedInvalidVote,
                Vec::new(),
            );
        }
    };

    let Some(add_vote_outcome) = add_vote_report else {
        let intents = vec![
            PbftVoteProgressIntent::MarkKnown {
                vote_hash: fact.identity.vote_hash,
            },
            PbftVoteProgressIntent::InsertVerifiedVote {
                vote,
                two_t_plus_one_threshold: context.two_t_plus_one_threshold,
            },
        ];
        return PbftVoteProgressPlan::terminal(
            PbftVoteProgressStatus::PendingVerifiedVoteInsert,
            intents,
        );
    };

    plan_from_add_vote_outcome(fact, context, add_vote_outcome)
}

fn plan_from_add_vote_outcome(
    fact: PbftVoteProgressFact,
    context: PbftVoteProgressContext,
    add_vote_outcome: AddVerifiedVoteOutcome,
) -> PbftVoteProgressPlan {
    if let Some(conflicting_vote_hash) = add_vote_outcome.conflicting_vote_hash {
        let mut intents = vec![PbftVoteProgressIntent::MarkKnown {
            vote_hash: fact.identity.vote_hash,
        }];
        if context.slashing_enabled {
            intents.push(PbftVoteProgressIntent::ReportSlashing {
                incoming_vote_hash: fact.identity.vote_hash,
                conflicting_vote_hash,
            });
        }

        return PbftVoteProgressPlan {
            status: PbftVoteProgressStatus::ConflictingVote,
            intents,
            add_vote_outcome: Some(add_vote_outcome),
            threshold_decision: add_vote_outcome.threshold_decision,
            conflicting_vote_hash: Some(conflicting_vote_hash),
        };
    }

    if add_vote_outcome.duplicate_vote_hash {
        return PbftVoteProgressPlan {
            status: PbftVoteProgressStatus::DuplicateVerifiedVote,
            intents: vec![PbftVoteProgressIntent::MarkKnown {
                vote_hash: fact.identity.vote_hash,
            }],
            add_vote_outcome: Some(add_vote_outcome),
            threshold_decision: add_vote_outcome.threshold_decision,
            conflicting_vote_hash: None,
        };
    }

    if !add_vote_outcome.inserted {
        return PbftVoteProgressPlan {
            status: PbftVoteProgressStatus::RejectedInvalidVote,
            intents: Vec::new(),
            add_vote_outcome: Some(add_vote_outcome),
            threshold_decision: add_vote_outcome.threshold_decision,
            conflicting_vote_hash: None,
        };
    }

    let drive_progress = add_vote_outcome
        .threshold_decision
        .is_some_and(|decision| decision.two_t_plus_one_reached || decision.t_plus_one_reached);
    let mut intents = vec![
        PbftVoteProgressIntent::MarkKnown {
            vote_hash: fact.identity.vote_hash,
        },
        PbftVoteProgressIntent::GossipVote {
            vote_hash: fact.identity.vote_hash,
        },
    ];
    if fact.valid_stale_reward_vote {
        intents.push(PbftVoteProgressIntent::PersistExtraRewardVote {
            vote_hash: fact.identity.vote_hash,
        });
    }
    if let Some(decision) = add_vote_outcome.threshold_decision
        && let Some(kind) = decision.two_t_plus_one_kind
        && decision
            .two_t_plus_one_insert_outcome
            .is_some_and(|outcome| outcome.round_found && outcome.inserted)
        && fact.vote_type != PbftVoteType::Cert
        && fact.identity.period == context.current_period
        && fact.identity.round == context.current_round
    {
        intents.push(PbftVoteProgressIntent::PersistTwoTPlusOneVotes {
            kind,
            period: fact.identity.period,
            round: fact.identity.round,
            step: fact.identity.step,
            block_hash: fact.identity.block_hash,
        });
    }
    if drive_progress {
        intents.push(PbftVoteProgressIntent::DrivePbftProgress {
            period: fact.identity.period,
            round: fact.identity.round,
        });
    }

    PbftVoteProgressPlan {
        status: if drive_progress {
            PbftVoteProgressStatus::AcceptedWithProgress
        } else {
            PbftVoteProgressStatus::Accepted
        },
        intents,
        add_vote_outcome: Some(add_vote_outcome),
        threshold_decision: add_vote_outcome.threshold_decision,
        conflicting_vote_hash: None,
    }
}

#[cfg(test)]
mod tests;
