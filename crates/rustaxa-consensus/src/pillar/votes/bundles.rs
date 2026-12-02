//! Validate and assemble pillar vote bundles.

use super::*;

/// Plain pillar-vote fact used by PBFT pillar-vote bundle validation.
///
/// Purpose:
/// - Carries one C++-decoded pillar vote plus external facts that Rust does not
///   own yet, such as signature/eligibility prevalidation and DPoS vote weight.
///
/// Invariants:
/// - `vote_hash`, `period`, and `block_hash` must identify the same live C++
///   `PillarVote` object that will be inserted if the bundle is accepted.
/// - `weight` is the C++/FinalChain-derived eligible vote count for `voter`.
/// - `prevalidated` must be true only after C++ has accepted non-ported checks
///   such as signature recovery and DPoS weight lookup. Local-state conflicts
///   are enforced by this planner and by the Rust-backed insertion index.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PillarVoteFact {
    pub vote_hash: H256,
    pub period: u64,
    pub block_hash: H256,
    pub voter: H160,
    pub weight: u64,
    pub prevalidated: bool,
}

/// Stable status for a PBFT pillar-vote bundle planning pass.
///
/// These values are mapped to integer bridge codes and should remain stable for
/// C++ logging/tests.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PillarVoteBundleValidationStatus {
    Valid,
    EmptyBundle,
    VotePeriodMismatch,
    VoteBlockHashMismatch,
    PrevalidationFailed,
    ZeroWeight,
    VoterConflict,
    ThresholdNotReached,
    WeightOverflow,
}

impl PillarVoteBundleValidationStatus {
    /// Returns the stable CXX bridge code for this status.
    pub fn as_u8(self) -> u8 {
        match self {
            Self::Valid => 0,
            Self::EmptyBundle => 1,
            Self::VotePeriodMismatch => 2,
            Self::VoteBlockHashMismatch => 3,
            Self::PrevalidationFailed => 4,
            Self::ZeroWeight => 5,
            Self::VoterConflict => 6,
            Self::ThresholdNotReached => 7,
            Self::WeightOverflow => 8,
        }
    }
}

/// Deterministic decision returned for one PBFT pillar-vote bundle.
///
/// Outputs:
/// - `status` communicates the first deterministic rejection reason, or `Valid`.
/// - `accepted_vote_hashes` keeps backward-compatible accepted hashes in
///   deterministic all-vote lookup order.
/// - `accepted_votes` contains unique accepted vote hashes and weights in
///   deterministic all-vote lookup order when the bundle reaches threshold. C++
///   can use these as insertion facts without re-querying DPoS.
/// - `block_weight` is the unique accepted weight for the expected pillar block.
/// - `selected_weight` is the minimal above-threshold prefix weight.
/// - `first_bad_vote_hash` identifies the offending vote when a per-vote
///   validation status fails; otherwise it is zero.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PillarVoteBundlePlan {
    pub status: PillarVoteBundleValidationStatus,
    pub accepted_vote_hashes: Vec<H256>,
    pub accepted_votes: Vec<PillarVoteBundleAcceptedVote>,
    pub block_weight: u64,
    pub selected_weight: u64,
    pub first_bad_vote_hash: H256,
}

/// Deterministic vote-selection entry returned from bundle planning.
///
/// Invariants:
/// - `vote_hash` is the canonical hash for one deterministic accepted vote.
/// - `weight` is the non-zero weight supplied by C++/DPoS prevalidation facts.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PillarVoteBundleAcceptedVote {
    pub vote_hash: H256,
    pub weight: u64,
}

/// Planner for deterministic PBFT pillar-vote bundle acceptance.
///
/// The planner is side-effect free. It does not decode RLP, recover signatures,
/// query FinalChain, or mutate C++ vote indexes. Those dependencies are supplied
/// as plain facts by the C++ shim-owned caller.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PillarVoteBundlePlanner {
    expected_period: u64,
    expected_block_hash: H256,
    threshold: u64,
}

impl PillarVoteBundlePlanner {
    /// Creates a planner bound to the expected period/block context.
    pub fn new(expected_period: u64, expected_block_hash: H256, threshold: u64) -> Self {
        Self {
            expected_period,
            expected_block_hash,
            threshold,
        }
    }

    /// Evaluates a batch of plain vote facts.
    ///
    /// Validation behavior:
    /// - Context mismatches reject the whole bundle with the offending hash.
    /// - `prevalidated == false` rejects the whole bundle; C++ owns the concrete
    ///   non-ported validation reason.
    /// - Duplicate vote hashes are idempotent and do not recount weight.
    /// - Same-period same-voter different-hash conflicts reject the bundle.
    /// - Threshold accounting uses unique accepted votes only.
    pub fn plan(&self, facts: &[PillarVoteFact]) -> PillarVoteBundlePlan {
        if facts.is_empty() {
            return self.empty_plan(PillarVoteBundleValidationStatus::EmptyBundle, H256::zero());
        }

        let mut votes = PillarVotes::new();
        votes.initialize_period_data(self.expected_period, self.threshold);

        for fact in facts {
            if fact.period != self.expected_period {
                return self.empty_plan(
                    PillarVoteBundleValidationStatus::VotePeriodMismatch,
                    fact.vote_hash,
                );
            }

            if fact.block_hash != self.expected_block_hash {
                return self.empty_plan(
                    PillarVoteBundleValidationStatus::VoteBlockHashMismatch,
                    fact.vote_hash,
                );
            }

            if !fact.prevalidated {
                return self.empty_plan(
                    PillarVoteBundleValidationStatus::PrevalidationFailed,
                    fact.vote_hash,
                );
            }

            if fact.weight == 0 {
                return self
                    .empty_plan(PillarVoteBundleValidationStatus::ZeroWeight, fact.vote_hash);
            }

            let vote = fact.to_verified_pillar_vote();
            match votes.add_verified_vote(vote) {
                Ok(outcome) => {
                    if !outcome.accepted {
                        return self.empty_plan(
                            PillarVoteBundleValidationStatus::VoterConflict,
                            fact.vote_hash,
                        );
                    }
                }
                Err(_) => {
                    return self.empty_plan(
                        PillarVoteBundleValidationStatus::WeightOverflow,
                        fact.vote_hash,
                    );
                }
            }
        }

        let all_votes =
            votes.get_verified_votes(self.expected_period, self.expected_block_hash, false);
        let above_threshold =
            votes.get_verified_votes(self.expected_period, self.expected_block_hash, true);

        if !above_threshold.threshold_met {
            return PillarVoteBundlePlan {
                status: PillarVoteBundleValidationStatus::ThresholdNotReached,
                accepted_vote_hashes: Vec::new(),
                accepted_votes: Vec::new(),
                block_weight: all_votes.block_weight,
                selected_weight: 0,
                first_bad_vote_hash: H256::zero(),
            };
        }

        let accepted_votes: Vec<_> = all_votes
            .votes
            .iter()
            .map(|vote| PillarVoteBundleAcceptedVote {
                vote_hash: vote.vote_hash,
                weight: vote.weight,
            })
            .collect();
        let accepted_vote_hashes = accepted_votes.iter().map(|vote| vote.vote_hash).collect();

        PillarVoteBundlePlan {
            status: PillarVoteBundleValidationStatus::Valid,
            accepted_votes,
            accepted_vote_hashes,
            block_weight: all_votes.block_weight,
            selected_weight: above_threshold.selected_weight,
            first_bad_vote_hash: H256::zero(),
        }
    }

    fn empty_plan(
        &self,
        status: PillarVoteBundleValidationStatus,
        first_bad_vote_hash: H256,
    ) -> PillarVoteBundlePlan {
        PillarVoteBundlePlan {
            status,
            accepted_vote_hashes: Vec::new(),
            accepted_votes: Vec::new(),
            block_weight: 0,
            selected_weight: 0,
            first_bad_vote_hash,
        }
    }
}

impl PillarVoteFact {
    pub(super) fn to_verified_pillar_vote(&self) -> VerifiedPillarVote {
        VerifiedPillarVote {
            vote: PillarVote {
                period: self.period,
                block_hash: self.block_hash,
                signature: [0u8; 65],
            },
            vote_hash: self.vote_hash,
            voter: self.voter,
            weight: self.weight,
        }
    }
}
