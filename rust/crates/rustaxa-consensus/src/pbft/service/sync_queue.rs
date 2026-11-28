//! Owns the native period queue and drains eligible sync items.

use super::*;

impl PbftService {
    /// Resets the native PBFT sync queue-drain cursor after bootstrap.
    ///
    /// Calls made before readiness are ignored. The live period-data sidecars
    /// remain external executor inputs, while action ordering and report state
    /// stay within the manager lock domain.
    pub fn begin_pbft_sync_queue_drain(&self) {
        if !self.readiness.is_ready() {
            return;
        }
        let mut manager = self.manager_state();
        manager.pbft_sync_queue_drain_session = create_pbft_sync_queue_drain_session();
    }

    /// Returns the next external queue-drain executor step after bootstrap.
    ///
    /// `None` denotes incomplete bootstrap. Queue size and period come from
    /// manager-owned queue and chain state; cursor advancement and requested
    /// stale cleanup occur under the same manager lock. The infallible native
    /// cleanup step is acknowledged internally and is never exposed as a
    /// fallible C++ executor action.
    pub fn pbft_sync_queue_drain_next(&self) -> Option<PbftSyncQueueDrainStep> {
        if !self.readiness.is_ready() {
            return None;
        }
        let mut manager = self.manager_state();
        loop {
            let queue_size = manager.period_data_queue.size();
            let current_period = manager.chain.head().size.saturating_add(1);
            let step = next_pbft_sync_queue_drain_step(
                &mut manager.pbft_sync_queue_drain_session,
                queue_size,
                current_period,
            );
            if step.action != crate::pbft::sync::PbftSyncQueueDrainAction::CleanOldData {
                return Some(step);
            }

            manager
                .period_data_queue
                .clean_old_data(step.clean_before_period);
            let result = report_pbft_sync_queue_drain_step(
                &mut manager.pbft_sync_queue_drain_session,
                PbftSyncQueueDrainReport {
                    action: crate::pbft::sync::PbftSyncQueueDrainAction::CleanOldData,
                    success: true,
                    accepted_period_data: false,
                },
            );
            debug_assert!(result.can_continue);
        }
    }

    /// Applies one external queue-drain report under the manager lock.
    ///
    /// `None` denotes incomplete bootstrap. Mismatched or failed reports are
    /// returned as native terminal results without exposing the cursor.
    pub fn report_pbft_sync_queue_drain(
        &self,
        report: PbftSyncQueueDrainReport,
    ) -> Option<PbftSyncQueueDrainReportResult> {
        if !self.readiness.is_ready() {
            return None;
        }
        let mut manager = self.manager_state();
        Some(report_pbft_sync_queue_drain_step(
            &mut manager.pbft_sync_queue_drain_session,
            report,
        ))
    }

    /// Returns a coherent snapshot of manager-owned period-data queue state.
    pub fn period_data_queue_snapshot(&self) -> Result<PeriodDataQueueSnapshot> {
        let manager = self.manager_state();
        let chain = manager.chain.head();
        let current_period = chain
            .size
            .checked_add(1)
            .context("PBFT_PERIOD_DATA_QUEUE_CHAIN_PERIOD_OVERFLOW")?;
        Ok(manager.period_data_queue.snapshot(
            chain.size,
            current_period,
            chain.last_pbft_block_hash,
        ))
    }

    /// Clears all manager-owned period-data queue metadata.
    pub fn clear_period_data_queue(&self) {
        self.manager_state().period_data_queue.clear();
    }

    /// Admits one complete period-data queue request under manager ownership.
    ///
    /// Sequencing rejection is represented in the returned outcome. Checked
    /// arithmetic errors are returned without partial mutation.
    pub fn push_period_data_queue(
        &self,
        request: PeriodDataQueuePushRequest,
    ) -> Result<PeriodDataQueuePushOutcome> {
        self.manager_state().period_data_queue.push(request)
    }

    /// Decodes and admits one encoded period-data payload.
    ///
    /// Deterministic payload inspection completes before the manager lock is
    /// acquired, so malformed bytes cannot partially mutate queue state.
    pub fn push_encoded_period_data_queue(
        &self,
        request: EncodedPeriodDataQueuePushRequest,
    ) -> Result<PeriodDataQueuePushOutcome> {
        self.manager.push_encoded_period_data_queue(request)
    }

    /// Pops the next manager-owned queue entry and certificate-source plan.
    ///
    /// An empty queue returns an error and leaves state unchanged.
    pub fn pop_period_data_queue(&self) -> Result<PeriodDataQueuePopPlan> {
        self.manager_state().period_data_queue.pop()
    }

    pub(crate) fn certified_sync_front(&self) -> Option<PeriodDataQueuePopPlan> {
        self.manager_state().period_data_queue.certified_front()
    }

    pub(crate) fn sync_front_matches(&self, expected: &PeriodDataQueuePopPlan) -> bool {
        self.certified_sync_front().is_some_and(|actual| {
            actual.entry_period == expected.entry_period
                && actual.source_peer_id == expected.source_peer_id
                && actual.period_data_rlp == expected.period_data_rlp
                && actual.cert_vote_rlps == expected.cert_vote_rlps
        })
    }

    /// Removes the exact queue head after terminal rejection or paired publication.
    pub(crate) fn acknowledge_synced_period(
        &self,
        expected: &PeriodDataQueuePopPlan,
    ) -> Result<()> {
        let mut manager = self.manager_state();
        let current = manager
            .period_data_queue
            .certified_front()
            .context("PBFT_SYNC_CERTIFIED_FRONT_MISSING")?;
        ensure!(
            current.entry_period == expected.entry_period
                && current.source_peer_id == expected.source_peer_id
                && current.period_data_rlp == expected.period_data_rlp
                && current.cert_vote_rlps == expected.cert_vote_rlps,
            "PBFT_SYNC_CERTIFIED_FRONT_CHANGED"
        );
        manager.period_data_queue.pop()?;
        let syncing_period = manager
            .period_data_queue
            .syncing_period(manager.chain.head().size);
        drop(manager);
        self.network.update_pbft_sync_period(syncing_period)?;
        Ok(())
    }

    /// Removes queue entries older than `period`.
    ///
    /// Returns the count of entries removed from the live queue.
    pub fn clean_old_period_data_queue(&self, period: u64) -> usize {
        self.manager_state()
            .period_data_queue
            .clean_old_data(period)
    }
}
