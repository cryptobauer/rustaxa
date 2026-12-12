//! Publishes committed manager and proposal state during period advance.

use super::*;

impl PbftService {
    /// Requires the successor of a nonzero finalized height. Commits proposal deletions
    /// before updating either live index.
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

    /// Locks the manager before votes and proposals. Publishes the new period only after
    /// cleanup succeeds. A cleanup failure preserves the committed reset for retry.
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

    /// The commit callback lets tests inject a write failure before either index or the
    /// manager cursor changes.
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
