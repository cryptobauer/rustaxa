//! Verified PBFT vote index for Rust rewrite mode.
//!
//! This module models deterministic verified-vote bookkeeping used by consensus:
//! - uniqueness per `(period, round, step, voter)` with legacy next-vote exception,
//! - per-value vote aggregation by vote hash and cumulative weight,
//! - per-round 2t+1 voted-block mapping,
//! - network `t+1` next-voting step marker,
//! - period-based cleanup and deterministic snapshots.
//!
//! The structure owns only metadata and vote identity fields. Live C++ `PbftVote`
//! objects remain owned by the shim/caller.

use anyhow::{Result, anyhow};
use ethereum_types::{H160, H256};
use std::collections::BTreeMap;

use crate::pbft_reward_votes::PbftRewardVoteRoundCandidate;

mod admission;
mod queries;
mod thresholds;

pub use crate::pbft::voting::PbftVoteType;

/// 2t+1 voted-block category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum TwoTPlusOneVotedBlockType {
    SoftVotedBlock = 0,
    CertVotedBlock = 1,
    NextVotedBlock = 2,
    NextVotedNullBlock = 3,
}

impl TryFrom<u8> for TwoTPlusOneVotedBlockType {
    type Error = anyhow::Error;

    fn try_from(value: u8) -> Result<Self> {
        match value {
            0 => Ok(Self::SoftVotedBlock),
            1 => Ok(Self::CertVotedBlock),
            2 => Ok(Self::NextVotedBlock),
            3 => Ok(Self::NextVotedNullBlock),
            _ => Err(anyhow!("unsupported 2t+1 voted-block type value: {value}")),
        }
    }
}

impl From<TwoTPlusOneVotedBlockType> for u8 {
    fn from(value: TwoTPlusOneVotedBlockType) -> Self {
        value as u8
    }
}

/// Plain vote metadata stored by Rust.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedVote {
    pub vote_hash: H256,
    pub block_hash: H256,
    pub voter: H160,
    pub period: u64,
    pub round: u64,
    pub step: u64,
    pub vote_type: PbftVoteType,
    pub weight: u64,
}

impl VerifiedVote {
    /// Creates a new verified-vote payload.
    ///
    /// `weight` must be non-zero.
    #[allow(
        clippy::too_many_arguments,
        reason = "The verified view records separate signed vote fields and verification data."
    )]
    pub fn new(
        vote_hash: H256,
        block_hash: H256,
        voter: H160,
        period: u64,
        round: u64,
        step: u64,
        vote_type: PbftVoteType,
        weight: u64,
    ) -> Result<Self> {
        if weight == 0 {
            return Err(anyhow!(
                "verified vote cannot be inserted with zero weight: vote {vote_hash:#x}"
            ));
        }

        Ok(Self {
            vote_hash,
            block_hash,
            voter,
            period,
            round,
            step,
            vote_type,
            weight,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct UniqueVoteRef {
    vote_hash: H256,
    block_hash: H256,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct UniqueVoterVotes {
    primary: UniqueVoteRef,
    secondary: Option<UniqueVoteRef>,
}

/// Per-voted-value aggregation.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VotesWithWeight {
    pub weight: u64,
    pub votes: BTreeMap<H256, VerifiedVote>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct StepVotes {
    max_value_weight: u64,
    votes: BTreeMap<H256, VotesWithWeight>,
    unique_voters: BTreeMap<H160, UniqueVoterVotes>,
}

/// Step-level snapshot for one voted block hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepVotesSnapshotEntry {
    pub block_hash: H256,
    pub total_weight: u64,
    pub vote_hashes: Vec<H256>,
}

/// 2t+1 voted block hash and step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VotedBlock {
    pub hash: H256,
    pub step: u64,
}

/// 2t+1 voted-block insertion outcome for one `(period, round, kind)` key.
///
/// `round_found` indicates whether the requested round exists. `inserted` is
/// true only when the key was previously unset and the new mapping was stored.
/// When `round_found` is true and `inserted` is false, the existing mapping is
/// preserved (first-writer-wins).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TwoTPlusOneInsertOutcome {
    pub round_found: bool,
    pub inserted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct RoundVerifiedVotes {
    two_t_plus_one_voted_blocks: BTreeMap<TwoTPlusOneVotedBlockType, VotedBlock>,
    step_votes: BTreeMap<u64, StepVotes>,
    network_t_plus_one_step: u64,
}

/// The entries that one vote can change. Marker types have four possible values.
pub(crate) struct VerifiedVoteCheckpoint {
    highest_next_quorum_round: Option<u64>,
    identity: crate::pbft_vote_progress::PbftVoteIdentity,
    round: Option<RoundCheckpoint>,
}

struct RoundCheckpoint {
    markers: BTreeMap<TwoTPlusOneVotedBlockType, VotedBlock>,
    network_step: u64,
    step: Option<StepCheckpoint>,
}

struct StepCheckpoint {
    max_value_weight: u64,
    voter: Option<UniqueVoterVotes>,
    bucket_weight: Option<u64>,
    vote_present: bool,
}

/// Unique-voter precheck outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UniqueVoterCheckOutcome {
    pub is_unique: bool,
    pub conflicting_vote_hash: Option<H256>,
}

/// Unique-voter insert outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UniqueVoterInsertOutcome {
    pub accepted: bool,
    pub conflicting_vote_hash: Option<H256>,
    pub used_secondary_slot: bool,
    pub duplicate_vote_hash: bool,
}

/// Insert/update result for voted-value aggregation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VotedValueInsertOutcome {
    pub inserted: bool,
    pub total_weight: u64,
    pub votes_count: usize,
}

/// Result of one deterministic verified-vote insertion with optional threshold
/// decisioning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AddVerifiedVoteOutcome {
    pub inserted: bool,
    pub total_weight: u64,
    pub votes_count: usize,
    pub conflicting_vote_hash: Option<H256>,
    pub used_secondary_slot: bool,
    pub duplicate_vote_hash: bool,
    pub threshold_decision: Option<ThresholdDecisionOutcome>,
}

/// Outcome of an atomic verified-vote insert operation.
///
/// The operation first performs unique-voter tracking and then voted-value
/// aggregation as one logical unit:
/// - uniqueness conflicts return the conflicting vote hash for slashing
///   decisions and do not touch voted-value aggregation,
/// - voted-value insertion reports deterministic aggregate counters,
/// - voted-value insertion errors roll back unique-voter state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AtomicVoteInsertOutcome {
    pub inserted: bool,
    pub total_weight: u64,
    pub votes_count: usize,
    pub conflicting_vote_hash: Option<H256>,
    pub used_secondary_slot: bool,
    pub duplicate_vote_hash: bool,
}

/// Snapshot of one 2t+1 mapping entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TwoTPlusOneSnapshotEntry {
    pub period: u64,
    pub round: u64,
    pub kind: TwoTPlusOneVotedBlockType,
    pub block_hash: H256,
    pub step: u64,
}

/// Snapshot of one round-level marker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoundMarkerSnapshot {
    pub period: u64,
    pub round: u64,
    pub network_t_plus_one_step: u64,
}

/// Deterministic round-advance decision derived from stored next-vote 2t+1
/// mappings for one period.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DetermineNewRoundOutcome {
    pub new_round: u64,
    pub source_round: u64,
    pub source_kind: TwoTPlusOneVotedBlockType,
    pub block_hash: H256,
    pub step: u64,
}

/// Deterministic threshold decision outcome for one verified vote.
///
/// This captures state transitions owned by `VerifiedVotes` once vote
/// aggregation has produced `total_weight` and the caller supplies the per-vote
/// 2t+1 threshold:
/// - `t_plus_one_reached` / `network_t_plus_one_step_updated` describe `next`
///   vote t+1 handling,
/// - `two_t_plus_one_reached` describes whether 2t+1 was met,
/// - `two_t_plus_one_kind` and `two_t_plus_one_insert_outcome` describe mapped
///   2t+1 marker insertion (first-writer-wins, existing-round-only).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThresholdDecisionOutcome {
    pub t_plus_one_reached: bool,
    pub network_t_plus_one_step_updated: bool,
    pub two_t_plus_one_reached: bool,
    pub two_t_plus_one_kind: Option<TwoTPlusOneVotedBlockType>,
    pub two_t_plus_one_insert_outcome: Option<TwoTPlusOneInsertOutcome>,
}

/// Rust-owned verified-votes index.
#[derive(Debug, Clone, Default)]
pub struct VerifiedVotes {
    highest_next_quorum_round: BTreeMap<u64, u64>,
    votes: BTreeMap<u64, BTreeMap<u64, RoundVerifiedVotes>>,
}

/// Side-effect-free cleanup plan for verified-vote periods.
///
/// The plan owns exact stale period and vote-hash identities so a caller can
/// finish all fallible durable work before applying direct in-memory removals.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct VerifiedVotesCleanupPlan {
    first_period_to_keep: u64,
    stale_periods: Vec<u64>,
    stale_vote_hashes: Vec<H256>,
}

impl VerifiedVotesCleanupPlan {
    /// First PBFT period retained by the cleanup.
    pub const fn first_period_to_keep(&self) -> u64 {
        self.first_period_to_keep
    }

    /// Number of complete period maps removed by the cleanup.
    pub fn periods_removed(&self) -> u64 {
        self.stale_periods.len() as u64
    }

    /// Number of distinct verified votes removed by the cleanup.
    pub fn votes_removed(&self) -> u64 {
        self.stale_vote_hashes.len() as u64
    }

    pub(crate) fn stale_vote_hashes(&self) -> &[H256] {
        &self.stale_vote_hashes
    }
}

impl VerifiedVotes {
    pub(crate) fn step_weights(&self, period: u64, round: u64, step: u64) -> (u64, u64) {
        let Some(step) = self
            .get_round(period, round)
            .and_then(|round| round.step_votes.get(&step))
        else {
            return (0, 0);
        };
        (
            step.max_value_weight,
            step.votes
                .get(&H256::zero())
                .map_or(0, |bucket| bucket.weight),
        )
    }

    /// Creates an empty verified-votes index.
    pub fn new() -> Self {
        Self::default()
    }

    /// Captures the voter slot, bucket weight, and markers before admission.
    pub(crate) fn checkpoint_vote(
        &self,
        identity: crate::pbft_vote_progress::PbftVoteIdentity,
    ) -> VerifiedVoteCheckpoint {
        let round = self
            .get_round(identity.period, identity.round)
            .map(|round| {
                let step = round.step_votes.get(&identity.step).map(|step| {
                    let bucket = step.votes.get(&identity.block_hash);
                    StepCheckpoint {
                        max_value_weight: step.max_value_weight,
                        voter: step.unique_voters.get(&identity.voter).cloned(),
                        bucket_weight: bucket.map(|bucket| bucket.weight),
                        vote_present: bucket
                            .is_some_and(|bucket| bucket.votes.contains_key(&identity.vote_hash)),
                    }
                });
                RoundCheckpoint {
                    markers: round.two_t_plus_one_voted_blocks.clone(),
                    network_step: round.network_t_plus_one_step,
                    step,
                }
            });
        VerifiedVoteCheckpoint {
            highest_next_quorum_round: self
                .highest_next_quorum_round
                .get(&identity.period)
                .copied(),
            identity,
            round,
        }
    }

    /// Restores the changed entries and removes branches created by admission.
    pub(crate) fn restore_vote(&mut self, checkpoint: VerifiedVoteCheckpoint) {
        let id = checkpoint.identity;
        match checkpoint.highest_next_quorum_round {
            Some(round) => {
                self.highest_next_quorum_round.insert(id.period, round);
            }
            None => {
                self.highest_next_quorum_round.remove(&id.period);
            }
        }
        let Some(rounds) = self.votes.get_mut(&id.period) else {
            return;
        };
        let Some(previous_round) = checkpoint.round else {
            rounds.remove(&id.round);
            if rounds.is_empty() {
                self.votes.remove(&id.period);
            }
            return;
        };
        let round = rounds
            .get_mut(&id.round)
            .expect("vote admission preserves existing rounds");
        round.network_t_plus_one_step = previous_round.network_step;
        round.two_t_plus_one_voted_blocks = previous_round.markers;
        let Some(previous_step) = previous_round.step else {
            round.step_votes.remove(&id.step);
            return;
        };
        let step = round
            .step_votes
            .get_mut(&id.step)
            .expect("vote admission preserves existing steps");
        step.max_value_weight = previous_step.max_value_weight;
        match previous_step.voter {
            Some(voter) => {
                step.unique_voters.insert(id.voter, voter);
            }
            None => {
                step.unique_voters.remove(&id.voter);
            }
        }
        match previous_step.bucket_weight {
            Some(weight) => {
                let bucket = step
                    .votes
                    .get_mut(&id.block_hash)
                    .expect("vote admission preserves existing buckets");
                bucket.weight = weight;
                if !previous_step.vote_present {
                    bucket.votes.remove(&id.vote_hash);
                }
            }
            None => {
                step.votes.remove(&id.block_hash);
            }
        }
    }

    /// Plans removal of all periods `< pbft_period` without mutating state.
    pub fn plan_cleanup_votes_by_period(&self, pbft_period: u64) -> VerifiedVotesCleanupPlan {
        let stale_periods = self
            .votes
            .keys()
            .copied()
            .take_while(|period| *period < pbft_period)
            .collect::<Vec<_>>();
        let stale_vote_hashes = stale_periods
            .iter()
            .flat_map(|period| self.votes[period].values())
            .flat_map(|round| round.step_votes.values())
            .flat_map(|step| step.votes.values())
            .flat_map(|value| value.votes.keys().copied())
            .collect();
        VerifiedVotesCleanupPlan {
            first_period_to_keep: pbft_period,
            stale_periods,
            stale_vote_hashes,
        }
    }

    /// Applies an already captured cleanup plan using direct removals only.
    ///
    /// Callers must serialize planning and application against other mutation.
    pub fn apply_cleanup_votes_by_period(&mut self, plan: &VerifiedVotesCleanupPlan) {
        for period in &plan.stale_periods {
            self.highest_next_quorum_round.remove(period);
            self.votes.remove(period);
        }
    }

    /// Removes all periods `< pbft_period`.
    pub fn cleanup_votes_by_period(&mut self, pbft_period: u64) {
        let plan = self.plan_cleanup_votes_by_period(pbft_period);
        self.apply_cleanup_votes_by_period(&plan);
    }

    fn get_round(&self, period: u64, round: u64) -> Option<&RoundVerifiedVotes> {
        self.votes
            .get(&period)
            .and_then(|rounds| rounds.get(&round))
    }
}

#[cfg(test)]
mod tests;
