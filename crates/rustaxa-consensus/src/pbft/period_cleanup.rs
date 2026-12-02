//! Native PBFT period-state cleanup for verified-vote/proposed-block siblings.
//!
//! This boundary owns one atomic transition step: plan stale verified-vote and
//! proposed-block candidate rows, persist proposal-row deletions when required,
//! and only then publish sibling in-memory cleanup. Rejected transitions do
//! not publish mutable cleanup state.

use crate::{
    pbft_vote_runtime::PbftVerifiedVotesService,
    proposed_blocks::{
        ProposedBlockPeriodHashes, ProposedBlocksService, append_proposed_blocks_cleanup_to_batch,
    },
};
use anyhow::Result;
use rustaxa_storage::{Storage, StorageWriteBatch};

/// Typed PBFT period-state cleanup status emitted by Rust-owned cleanup calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum PbftPeriodStateCleanupStatus {
    /// The cleanup request was valid but no stale data existed for persistence or
    /// in-memory cleanup.
    NotRequired,
    /// Cleanup persisted/staged required state and applied in-memory removals.
    Applied,
    /// Cleanup request was rejected due to validation or durable-write failure.
    Rejected,
}

/// Result of one period-state cleanup attempt.
///
/// Counts describe only the mutation published by this call. Rejected results
/// always report zero mutations and `transition_published == false`; valid
/// no-op results publish the transition with zero counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PbftPeriodStateCleanupResult {
    /// Typed cleanup outcome.
    pub status: PbftPeriodStateCleanupStatus,
    /// Stable diagnostic code for rejected calls, otherwise empty.
    pub error_code: String,
    /// Whether the cleanup transition was durably accepted and published.
    pub transition_published: bool,
    /// Finalized PBFT-chain size supplied by the caller.
    pub finalized_chain_size: u64,
    /// New PBFT period supplied by the caller.
    pub new_period: u64,
    /// Complete verified-vote period maps removed from memory.
    pub verified_vote_periods_removed: u64,
    /// Individual verified votes removed from memory.
    pub verified_votes_removed: u64,
    /// Canonical verified-vote payloads removed from memory.
    pub vote_payloads_removed: u64,
    /// Proposed-block period maps removed from memory.
    pub proposed_block_periods_removed: u64,
    /// Individual proposed blocks removed from memory and storage.
    pub proposed_blocks_removed: u64,
    /// Whether durable proposed-block deletion was required.
    pub persistence_required: bool,
    /// Number of durable proposed-block deletes committed by the batch.
    pub persistence_applied_deletes: u64,
}

const CLEANUP_EMPTY_FINALIZED_CHAIN: &str = "PBFT_PERIOD_STATE_CLEANUP_EMPTY_FINALIZED_CHAIN";
const CLEANUP_INVALID_SUCCESSOR: &str = "PBFT_PERIOD_STATE_CLEANUP_INVALID_SUCCESSOR";
const CLEANUP_STORAGE_DELETE: &str = "PBFT_PERIOD_STATE_CLEANUP_STORAGE_DELETE";
const CLEANUP_STORAGE_COMMIT: &str = "PBFT_PERIOD_STATE_CLEANUP_STORAGE_COMMIT";

/// Plans, persists, and publishes one cross-sibling PBFT period cleanup.
///
/// `finalized_chain_size` and `new_period` identify the exact checked period
/// transition. `commit` owns the single durable proposal-deletion batch and is
/// injectable only so native tests can prove failure-before-publication.
/// Successful results report exact vote, payload, and proposal removals;
/// validation or commit failures return typed rejected results with zero
/// published counts.
///
/// Locks are intentionally ordered as verified votes then proposed blocks and
/// remain held through commit. The order must not be inverted by adjacent
/// operations that borrow both siblings.
#[cfg(test)]
pub(crate) fn cleanup_period_state_with_commit<F>(
    verified_votes: &PbftVerifiedVotesService,
    proposed_blocks: &ProposedBlocksService,
    finalized_chain_size: u64,
    new_period: u64,
    commit: F,
) -> Result<PbftPeriodStateCleanupResult>
where
    F: FnOnce(&Storage, StorageWriteBatch) -> Result<()>,
{
    cleanup_period_state_with_commit_and_publish(
        verified_votes,
        proposed_blocks,
        finalized_chain_size,
        new_period,
        commit,
        || {},
    )
}

/// Performs cleanup and an infallible owner publication in one lock epoch.
///
/// `publish` runs after durable commit and live sibling cleanup, but before
/// either sibling guard is released. Callers must prevalidate it so no
/// fallible operation remains after cleanup publication begins.
pub(crate) fn cleanup_period_state_with_commit_and_publish<F, P>(
    verified_votes: &PbftVerifiedVotesService,
    proposed_blocks: &ProposedBlocksService,
    finalized_chain_size: u64,
    new_period: u64,
    commit: F,
    publish: P,
) -> Result<PbftPeriodStateCleanupResult>
where
    F: FnOnce(&Storage, StorageWriteBatch) -> Result<()>,
    P: FnOnce(),
{
    if finalized_chain_size == 0 {
        return Ok(rejected(
            finalized_chain_size,
            new_period,
            CLEANUP_EMPTY_FINALIZED_CHAIN,
        ));
    }

    if finalized_chain_size.checked_add(1) != Some(new_period) {
        return Ok(rejected(
            finalized_chain_size,
            new_period,
            CLEANUP_INVALID_SUCCESSOR,
        ));
    }

    let mut runtime = verified_votes
        .lock()
        .map_err(|_| anyhow::Error::msg("PBFT_VERIFIED_VOTES_SERVICE_LOCK_POISONED"))?;
    let mut proposed_blocks = proposed_blocks
        .write()
        .map_err(|_| anyhow::Error::msg("PBFT_PROPOSED_BLOCKS_SERVICE_LOCK_POISONED"))?;

    let vote_plan = runtime.plan_cleanup_votes_by_period(finalized_chain_size);
    let proposed_plan = proposed_blocks.cleanup_candidates(new_period);
    let proposed_blocks_removed = proposed_block_count(&proposed_plan);
    let any_memory_cleanup = vote_plan.periods_removed() != 0
        || vote_plan.payloads_removed() != 0
        || !proposed_plan.is_empty();

    if !any_memory_cleanup {
        publish();
        return Ok(PbftPeriodStateCleanupResult {
            status: PbftPeriodStateCleanupStatus::NotRequired,
            error_code: String::new(),
            transition_published: true,
            finalized_chain_size,
            new_period,
            verified_vote_periods_removed: 0,
            verified_votes_removed: 0,
            vote_payloads_removed: 0,
            proposed_block_periods_removed: 0,
            proposed_blocks_removed: 0,
            persistence_required: false,
            persistence_applied_deletes: 0,
        });
    }

    if proposed_blocks_removed != 0 {
        let storage = verified_votes.storage();
        let mut batch = storage.create_write_batch();
        let appended =
            match append_proposed_blocks_cleanup_to_batch(storage, &mut batch, &proposed_plan) {
                Ok(appended) => appended,
                Err(_) => {
                    return Ok(rejected(
                        finalized_chain_size,
                        new_period,
                        CLEANUP_STORAGE_DELETE,
                    ));
                }
            };
        if commit(storage, batch).is_err() {
            return Ok(rejected(
                finalized_chain_size,
                new_period,
                CLEANUP_STORAGE_COMMIT,
            ));
        }
        debug_assert_eq!(appended, proposed_blocks_removed);
    }

    let result = PbftPeriodStateCleanupResult {
        status: PbftPeriodStateCleanupStatus::Applied,
        error_code: String::new(),
        transition_published: true,
        finalized_chain_size,
        new_period,
        verified_vote_periods_removed: vote_plan.periods_removed(),
        verified_votes_removed: vote_plan.votes_removed(),
        vote_payloads_removed: vote_plan.payloads_removed(),
        proposed_block_periods_removed: proposed_plan.len() as u64,
        proposed_blocks_removed,
        persistence_required: proposed_blocks_removed != 0,
        persistence_applied_deletes: proposed_blocks_removed,
    };

    runtime.apply_cleanup_votes_by_period(&vote_plan);
    for plan in &proposed_plan {
        proposed_blocks.remove_period(plan.period);
    }
    publish();
    Ok(result)
}

fn proposed_block_count(plan: &[ProposedBlockPeriodHashes]) -> u64 {
    plan.iter()
        .map(|entry| entry.block_hashes.len() as u64)
        .sum()
}

fn rejected(
    finalized_chain_size: u64,
    new_period: u64,
    error_code: &str,
) -> PbftPeriodStateCleanupResult {
    PbftPeriodStateCleanupResult {
        status: PbftPeriodStateCleanupStatus::Rejected,
        error_code: error_code.to_owned(),
        transition_published: false,
        finalized_chain_size,
        new_period,
        verified_vote_periods_removed: 0,
        verified_votes_removed: 0,
        vote_payloads_removed: 0,
        proposed_block_periods_removed: 0,
        proposed_blocks_removed: 0,
        persistence_required: false,
        persistence_applied_deletes: 0,
    }
}

#[cfg(test)]
mod tests;
