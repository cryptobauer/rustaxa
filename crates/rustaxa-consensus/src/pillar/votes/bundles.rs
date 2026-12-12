//! Validate and assemble pillar vote bundles.

use super::*;

/// The caller supplies a recovered voter and eligible vote count for the same signed vote.
/// Set `prevalidated` only after checking that vote.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PillarVoteFact {
    pub vote_hash: H256,
    pub period: u64,
    pub block_hash: H256,
    pub voter: H160,
    pub weight: u64,
    pub prevalidated: bool,
}

/// Reports the first failure when a pillar vote bundle cannot be accepted.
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

/// A valid bundle includes the accepted hashes and their weights in deterministic lookup
/// order.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PillarVoteBundlePlan {
    pub status: PillarVoteBundleValidationStatus,
    pub accepted_vote_hashes: Vec<H256>,
    pub accepted_votes: Vec<PillarVoteBundleAcceptedVote>,
    pub block_weight: u64,
    pub selected_weight: u64,
    pub first_bad_vote_hash: H256,
}

/// Identifies the accepted vote and its nonzero eligible vote count.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PillarVoteBundleAcceptedVote {
    pub vote_hash: H256,
    pub weight: u64,
}

/// Evaluates the supplied identities and weights without changing the vote index.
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

    /// Counts duplicate hashes once. A mismatched context, failed prevalidation or
    /// conflicting vote from the same voter rejects the bundle.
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
