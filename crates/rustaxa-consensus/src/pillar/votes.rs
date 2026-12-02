//! Deterministic pillar-vote aggregation for Rust rewrite work.
//!
//! This module mirrors the pure in-memory state owned by C++
//! `pillar_chain::PillarVotes`: period initialization, per-period voter
//! uniqueness, per-block vote-weight accumulation, threshold subset selection,
//! and stale-period cleanup. It also exposes stateless pillar-vote inspection
//! for native pillar admission before DPoS lookup. Application-root services
//! compose eligibility, storage fallback, networking, persistence, and
//! finalization around this deterministic in-memory owner.

mod relevance;
pub use relevance::plan_pillar_vote_relevance;
mod bundles;
pub use bundles::{
    PillarVoteBundleAcceptedVote, PillarVoteBundlePlan, PillarVoteBundlePlanner,
    PillarVoteBundleValidationStatus, PillarVoteFact,
};

use anyhow::{Context, Result, anyhow, ensure};
use ethereum_types::{H160, H256};
use rustaxa_types::PillarVote;
use std::cmp::Reverse;
use std::collections::{BTreeMap, btree_map::Entry};

/// Inspection output for one PillarVote RLP payload.
///
/// Inputs:
/// - `vote_rlp`: raw pillar-vote RLP bytes.
/// - Outputs include the deterministic decoded vote metadata and whether the
///   recoverable ECDSA signature is valid for the unsigned vote hash.
///
/// Invariants:
/// - `vote_hash` is always computed as `sha3(encodeSolidity(true))`.
/// - `period`, `block_hash`, and `vote_hash` always reflect decoded vote
///   fields and canonical recomputation.
/// - `signature_valid == false` means recovery against
///   `sha3(encodeSolidity(false))` failed; caller can still use decoded fields.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PillarVoteInspection {
    /// Decoded vote period.
    pub period: u64,
    /// Decoded pillar block hash target.
    pub block_hash: H256,
    /// Canonical signed vote hash (`sha3(encodeSolidity(true))`).
    pub vote_hash: H256,
    /// Recovered signer address when signature verification succeeds; zero on failure.
    pub voter: H160,
    /// Recovery/verification result for the 65-byte recoverable signature.
    pub signature_valid: bool,
}

/// Inspects and verifies one PillarVote RLP payload.
///
/// This helper is the Rust-side replacement for callers that currently need:
/// - RLP decoding
/// - deterministic vote hash reconstruction
/// - signature recovery from the recoverable signature layout used by C++.
///
/// Returns:
/// - `Ok(PillarVoteInspection)` for well-formed RLP.
/// - `Err(anyhow::Error)` when RLP decoding fails.
pub fn inspect_pillar_vote_from_rlp(vote_rlp: &[u8]) -> Result<PillarVoteInspection> {
    let vote = PillarVote::decode_rlp(vote_rlp)
        .context("could not decode PillarVote RLP for inspection")?;
    Ok(inspect_pillar_vote(&vote))
}

pub(super) fn inspect_pillar_vote(vote: &PillarVote) -> PillarVoteInspection {
    let vote_hash = vote.hash(true);
    let (voter, signature_valid) = vote
        .recover_voter_address()
        .filter(|address| *address != H160::zero())
        .map(|voter| (voter, true))
        .unwrap_or((H160::zero(), false));

    PillarVoteInspection {
        period: vote.period,
        block_hash: vote.block_hash,
        vote_hash,
        voter,
        signature_valid,
    }
}

/// Hash-and-voter identity for a pillar vote before validator weight is known.
///
/// This type lets manager validation query the Rust-owned uniqueness index
/// after Rust signature recovery but before C++ has looked up the validator's
/// DPoS vote count. It intentionally omits signature bytes and weight so it
/// cannot be confused with a verified aggregation input.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PillarVoteIdentity {
    /// Vote period.
    pub period: u64,
    /// Canonical signed vote hash.
    pub vote_hash: H256,
    /// Recovered voter address.
    pub voter: H160,
}

/// Plain input used to evaluate whether one pillar vote is relevant for local
/// acceptance and sidecar indexing.
///
/// Inputs are intentionally plain scalars and domain hashes so C++ can keep its
/// live vote sidecar ownership while delegating the relevance gate to Rust.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PillarVoteRelevanceFact {
    pub vote_period: u64,
    pub vote_block_hash: H256,
    pub current_pillar_block_period: Option<u64>,
    pub current_pillar_block_hash: Option<H256>,
    pub first_pillar_block_period: u64,
    pub pillar_blocks_interval: u64,
    pub vote_already_known: bool,
}

/// Deterministic status describing why a pillar vote is accepted or rejected by
/// relevance planning.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PillarVoteRelevanceStatus {
    Relevant,
    VoteAlreadyKnown,
    MissingCurrentPillarBlock,
    VotePeriodMismatch,
    VoteBlockHashMismatch,
}

impl PillarVoteRelevanceStatus {
    pub fn as_u8(self) -> u8 {
        match self {
            Self::Relevant => 0,
            Self::VoteAlreadyKnown => 1,
            Self::MissingCurrentPillarBlock => 2,
            Self::VotePeriodMismatch => 3,
            Self::VoteBlockHashMismatch => 4,
        }
    }
}

/// Deterministic relevance decision returned by one planner pass.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PillarVoteRelevancePlan {
    pub status: PillarVoteRelevanceStatus,
    pub is_relevant: bool,
}

impl PillarVoteRelevancePlan {
    /// Returns the stable bridge status code for this relevance decision.
    pub fn status_code(self) -> u8 {
        self.status.as_u8()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct WeightedPillarVotes {
    votes: BTreeMap<H256, VerifiedPillarVote>,
    weight: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct PeriodPillarVotes {
    block_votes: BTreeMap<H256, WeightedPillarVotes>,
    unique_voters: BTreeMap<H160, H256>,
    threshold: u64,
}

/// Verified pillar vote metadata accepted by the Rust aggregation domain.
///
/// Inputs:
/// - `vote`: typed pillar vote payload, including period, block hash, and
///   signature bytes.
/// - `vote_hash`: canonical signed vote hash. C++ computes this as
///   `sha3(vote.encodeSolidity(true))`; callers may pass it explicitly so a
///   future bridge can preserve the C++ sidecar identity without recomputing.
/// - `voter`: signer address already recovered and validated by the caller.
/// - `weight`: validator vote count used for weighted threshold aggregation.
///
/// Invariants:
/// - `vote_hash` identifies the signed vote and must be stable for the lifetime
///   of the entry.
/// - `weight` is non-zero. Zero vote counts are rejected before aggregation,
///   matching the manager-level C++ behavior.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedPillarVote {
    pub vote: PillarVote,
    pub vote_hash: H256,
    pub voter: H160,
    pub weight: u64,
}

impl VerifiedPillarVote {
    /// Builds a verified vote fact and computes the canonical signed vote hash.
    pub fn new(vote: PillarVote, voter: H160, weight: u64) -> Result<Self> {
        let vote_hash = vote.hash(true);
        Self::from_parts(vote, vote_hash, voter, weight)
    }

    /// Builds a verified vote fact from caller-supplied identity fields.
    ///
    /// This constructor is intended for bridge and parity-test callers that
    /// already have the C++ vote hash sidecar. It checks only domain-level
    /// invariants that are local to `PillarVotes`; cryptographic validation
    /// stays outside this module.
    pub fn from_parts(vote: PillarVote, vote_hash: H256, voter: H160, weight: u64) -> Result<Self> {
        ensure!(
            weight > 0,
            "verified pillar vote weight must be non-zero: vote {vote_hash:#x}"
        );
        Ok(Self {
            vote,
            vote_hash,
            voter,
            weight,
        })
    }

    /// Returns the period this vote belongs to.
    pub fn period(&self) -> u64 {
        self.vote.period
    }

    /// Returns the pillar block hash this vote supports.
    pub fn block_hash(&self) -> H256 {
        self.vote.block_hash
    }
}

/// Result of inserting one verified pillar vote.
///
/// Outputs:
/// - `accepted` is false only when the same voter already contributed a
///   different vote hash in the period.
/// - `duplicate` is true when the exact vote hash was already present; duplicate
///   inserts do not increase accumulated weight.
/// - `conflicting_vote_hash` identifies the existing vote for non-unique voter
///   attempts.
/// - `block_weight` is the full accumulated weight for the vote's block after
///   the operation, or the existing block weight for rejected conflicts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PillarVoteInsertOutcome {
    pub accepted: bool,
    pub duplicate: bool,
    pub conflicting_vote_hash: Option<H256>,
    pub block_weight: u64,
}

/// Lookup result for one period and pillar block.
///
/// `votes` contains either all verified votes for the block or, when
/// above-threshold selection is requested, the minimum deterministic prefix
/// whose cumulative weight reaches the period threshold.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PillarVotesLookup {
    pub threshold_met: bool,
    pub block_weight: u64,
    pub selected_weight: u64,
    pub votes: Vec<VerifiedPillarVote>,
}

/// Rust-owned pillar-vote registry.
///
/// The registry stores deterministic metadata only. It does not own C++ live
/// vote pointers, perform signature recovery, read storage, or call FinalChain.
/// Ordering is intentionally stable: maps are keyed by hashes/addresses and
/// above-threshold ties are broken by vote hash, unlike C++'s unordered-map
/// dependent equal-weight behavior.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PillarVotes {
    periods: BTreeMap<u64, PeriodPillarVotes>,
}

impl PillarVotes {
    /// Creates an empty pillar-vote registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the total number of stored vote hashes.
    pub fn len(&self) -> usize {
        self.periods
            .values()
            .flat_map(|period| period.block_votes.values())
            .map(|block_votes| block_votes.votes.len())
            .sum()
    }

    /// Returns true when no vote hashes are stored.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Checks exact `(period, block_hash, vote_hash)` membership.
    pub fn vote_exists(&self, vote: &VerifiedPillarVote) -> bool {
        self.periods
            .get(&vote.period())
            .and_then(|period| period.block_votes.get(&vote.block_hash()))
            .is_some_and(|block_votes| block_votes.votes.contains_key(&vote.vote_hash))
    }

    /// Checks whether `vote` is unique for its `(period, voter)`.
    ///
    /// Returns true when no vote for the voter exists in the period or the
    /// existing vote hash is identical. Returns false when the voter already
    /// contributed a different vote hash.
    pub fn is_unique_vote(&self, vote: &VerifiedPillarVote) -> bool {
        self.is_unique_vote_identity(PillarVoteIdentity {
            period: vote.period(),
            vote_hash: vote.vote_hash,
            voter: vote.voter,
        })
    }

    /// Checks whether one `(period, voter, vote_hash)` identity is unique.
    ///
    /// This is the pre-weight variant used by validation paths that have
    /// already recovered the signer but have not queried FinalChain for the
    /// validator's voting weight yet.
    pub fn is_unique_vote_identity(&self, identity: PillarVoteIdentity) -> bool {
        self.periods
            .get(&identity.period)
            .and_then(|period| period.unique_voters.get(&identity.voter))
            .is_none_or(|existing_hash| *existing_hash == identity.vote_hash)
    }

    /// Returns whether threshold/vote state has been initialized for `period`.
    pub fn period_data_initialized(&self, period: u64) -> bool {
        self.periods.contains_key(&period)
    }

    /// Initializes period state with its consensus threshold.
    ///
    /// The first call wins, matching C++ `std::map::insert` behavior. Existing
    /// period state and threshold are not overwritten.
    pub fn initialize_period_data(&mut self, period: u64, threshold: u64) -> bool {
        match self.periods.entry(period) {
            Entry::Vacant(entry) => {
                entry.insert(PeriodPillarVotes {
                    threshold,
                    ..Default::default()
                });
                true
            }
            Entry::Occupied(_) => false,
        }
    }

    /// Adds an already-verified vote to the registry.
    ///
    /// Errors:
    /// - returns an error when the period has not been initialized,
    /// - returns an error on accumulated weight overflow.
    ///
    /// Edge behavior:
    /// - exact duplicate vote hashes are accepted but do not add weight again,
    /// - same-period same-voter different-hash votes are rejected without
    ///   mutating aggregation state.
    pub fn add_verified_vote(
        &mut self,
        vote: VerifiedPillarVote,
    ) -> Result<PillarVoteInsertOutcome> {
        let period = vote.period();
        let block_hash = vote.block_hash();
        let period_votes = self.periods.get_mut(&period).ok_or_else(|| {
            anyhow!(
                "pillar period {period} is not initialized for verified vote {:#x}",
                vote.vote_hash
            )
        })?;

        let voter_slot = period_votes.unique_voters.entry(vote.voter);
        if let Entry::Occupied(existing) = &voter_slot
            && *existing.get() != vote.vote_hash
        {
            let block_weight = period_votes
                .block_votes
                .get(&block_hash)
                .map(|block_votes| block_votes.weight)
                .unwrap_or_default();
            return Ok(PillarVoteInsertOutcome {
                accepted: false,
                duplicate: false,
                conflicting_vote_hash: Some(*existing.get()),
                block_weight,
            });
        }

        let block_votes = period_votes.block_votes.entry(block_hash).or_default();
        if block_votes.votes.contains_key(&vote.vote_hash) {
            voter_slot.or_insert(vote.vote_hash);
            return Ok(PillarVoteInsertOutcome {
                accepted: true,
                duplicate: true,
                conflicting_vote_hash: None,
                block_weight: block_votes.weight,
            });
        }

        block_votes.weight = block_votes.weight.checked_add(vote.weight).ok_or_else(|| {
            anyhow!("pillar vote weight overflow for period {period}, block {block_hash:#x}")
        })?;
        voter_slot.or_insert(vote.vote_hash);
        block_votes.votes.insert(vote.vote_hash, vote);

        Ok(PillarVoteInsertOutcome {
            accepted: true,
            duplicate: false,
            conflicting_vote_hash: None,
            block_weight: block_votes.weight,
        })
    }

    /// Returns verified votes for one period and pillar block.
    ///
    /// When `above_threshold` is false, all block votes are returned in vote-hash
    /// order. When `above_threshold` is true, the block's accumulated weight
    /// must reach the period threshold; the result is then the smallest prefix
    /// sorted by descending weight and ascending vote hash whose selected weight
    /// reaches the threshold.
    pub fn get_verified_votes(
        &self,
        period: u64,
        pillar_block_hash: H256,
        above_threshold: bool,
    ) -> PillarVotesLookup {
        let Some(period_votes) = self.periods.get(&period) else {
            return empty_lookup();
        };
        let Some(block_votes) = period_votes.block_votes.get(&pillar_block_hash) else {
            return empty_lookup();
        };

        let threshold_met = block_votes.weight >= period_votes.threshold;
        if !above_threshold {
            return PillarVotesLookup {
                threshold_met,
                block_weight: block_votes.weight,
                selected_weight: block_votes.weight,
                votes: block_votes.votes.values().cloned().collect(),
            };
        }

        if !threshold_met {
            return PillarVotesLookup {
                threshold_met: false,
                block_weight: block_votes.weight,
                selected_weight: 0,
                votes: Vec::new(),
            };
        }

        let mut ranked_votes = block_votes.votes.values().collect::<Vec<_>>();
        ranked_votes.sort_unstable_by_key(|vote| (Reverse(vote.weight), vote.vote_hash));

        let mut selected = Vec::with_capacity(ranked_votes.len());
        let mut selected_weight = 0u64;
        for vote in ranked_votes {
            selected_weight = selected_weight.saturating_add(vote.weight);
            selected.push(vote.clone());
            if selected_weight >= period_votes.threshold {
                break;
            }
        }

        PillarVotesLookup {
            threshold_met: true,
            block_weight: block_votes.weight,
            selected_weight,
            votes: selected,
        }
    }

    /// Returns accumulated weight for one period and pillar block.
    pub fn vote_weight(&self, period: u64, pillar_block_hash: H256) -> u64 {
        self.periods
            .get(&period)
            .and_then(|period| period.block_votes.get(&pillar_block_hash))
            .map(|block_votes| block_votes.weight)
            .unwrap_or_default()
    }

    /// Returns the configured threshold for `period`, when initialized.
    pub fn threshold(&self, period: u64) -> Option<u64> {
        self.periods.get(&period).map(|period| period.threshold)
    }

    /// Returns all stored verified pillar votes in deterministic order.
    ///
    /// Entries are ordered by period, pillar block hash, and vote hash. This is
    /// intended for C++ shim sidecar pruning and diagnostic snapshots; it does
    /// not expose storage, networking, or signature validation behavior.
    pub fn snapshot_votes(&self) -> Vec<VerifiedPillarVote> {
        self.periods
            .values()
            .flat_map(|period| period.block_votes.values())
            .flat_map(|block_votes| block_votes.votes.values().cloned())
            .collect()
    }

    /// Removes all vote state with period lower than `min_period`.
    pub fn erase_votes(&mut self, min_period: u64) {
        self.periods = self.periods.split_off(&min_period);
    }
}

fn empty_lookup() -> PillarVotesLookup {
    PillarVotesLookup {
        threshold_met: false,
        block_weight: 0,
        selected_weight: 0,
        votes: Vec::new(),
    }
}

#[cfg(test)]
fn keccak256(data: &[u8]) -> H256 {
    use tiny_keccak::{Hasher, Keccak};

    let mut output = [0u8; 32];
    let mut hasher = Keccak::v256();
    hasher.update(data);
    hasher.finalize(&mut output);
    H256::from(output)
}

#[cfg(test)]
mod tests;
