//! Publishes committed manager and proposal state during period advance.

use super::*;

impl PbftService {
    /// Atomically cleans service-owned period state after PBFT finalization.
    ///
    /// `finalized_chain_size` must be nonzero and `new_period` must be its exact
    /// checked successor. The operation acquires verified votes before proposed
    /// blocks, plans both cleanups, commits all durable proposed-block deletes
    /// in one Rust storage batch, and only then publishes exact in-memory
    /// removals. Valid no-op transitions are published with zero counts.
    /// Validation or storage failures return a typed rejected result without
    /// memory publication; lock poison remains an operational error.
    #[cfg(test)]
    pub(crate) fn cleanup_period_state(
        &self,
        finalized_chain_size: u64,
        new_period: u64,
    ) -> Result<PbftPeriodStateCleanupResult> {
        cleanup_period_state_with_commit(
            self.verified_votes(),
            self.proposed_blocks(),
            finalized_chain_size,
            new_period,
            |storage, batch| {
                storage
                    .commit_write_batch_with_sync(batch, false)
                    .context("PBFT_PERIOD_STATE_CLEANUP_COMMIT")
            },
        )
    }

    /// Commits one externally executed PBFT period advance under native ownership.
    ///
    /// The manager reset provenance is validated before cleanup. Rust then
    /// acquires verified-vote and proposed-block siblings in the canonical
    /// manager-first order, commits durable cleanup before live cleanup
    /// publication, and publishes the new manager period only after cleanup
    /// succeeds. Invalid or duplicate period reports return the unchanged
    /// rejected manager snapshot; storage and cleanup failures return an error
    /// while preserving reset provenance so the operation can be retried.
    pub fn apply_period_advance(
        &self,
        new_period: u64,
    ) -> Result<crate::pbft::manager::PbftManagerRuntimeSnapshot> {
        self.apply_period_advance_with_commit(new_period, |storage, batch| {
            storage
                .commit_write_batch_with_sync(batch, false)
                .context("PBFT_PERIOD_ADVANCE_CLEANUP_COMMIT")
        })
    }

    /// Applies one period advance with an injected durable cleanup commit.
    ///
    /// This is the single native implementation behind the production commit
    /// boundary. The injected operation is used by tests to prove that a
    /// durable-write failure leaves manager reset provenance and both cleanup
    /// siblings unchanged, allowing the same transition to be retried.
    pub(crate) fn apply_period_advance_with_commit<F>(
        &self,
        new_period: u64,
        commit: F,
    ) -> Result<crate::pbft::manager::PbftManagerRuntimeSnapshot>
    where
        F: FnOnce(&Storage, StorageWriteBatch) -> Result<()>,
    {
        let Some(finalized_chain_size) = new_period.checked_sub(1) else {
            return Ok(self
                .manager
                .lock()
                .state
                .apply_committed_period_advance(new_period));
        };
        let mut manager = self.manager.lock();
        let plan = manager
            .state
            .plan_advance_period_after_reset(finalized_chain_size);
        if !plan.accepted || plan.new_period != new_period {
            return Ok(manager.state.apply_committed_period_advance(new_period));
        }

        let mut snapshot = None;
        let cleanup = cleanup_period_state_with_commit_and_publish(
            self.verified_votes(),
            self.proposed_blocks(),
            finalized_chain_size,
            new_period,
            commit,
            || {
                snapshot = Some(manager.state.apply_committed_period_advance(new_period));
            },
        )?;
        if cleanup.status == PbftPeriodStateCleanupStatus::Rejected || !cleanup.transition_published
        {
            return Err(anyhow::Error::msg(cleanup.error_code));
        }

        snapshot.context("PBFT_PERIOD_ADVANCE_PUBLICATION_MISSING")
    }
}
