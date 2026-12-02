//! Drives finalization actions from the native PBFT owner.

use super::*;

impl PbftService {
    fn run_finalization_executor_task(
        &self,
        task: impl FnOnce(&mut PbftManagerGuard<'_>) -> Result<PbftFinalizationOwnedActionDrain>,
    ) -> Result<PbftFinalizationExecutorBoundary> {
        let mut manager = self.manager_state();
        let result = task(&mut manager);
        let drain = manager.finish_finalization_executor(result)?;
        Ok(PbftFinalizationExecutorBoundary {
            next_step: drain.next_step,
            cleared_anchor_dag_cache: drain.cleared_anchor_dag_cache,
            has_snapshot: drain.has_snapshot,
            expired_dag_hashes: drain.expired_dag_hashes,
            refresh_dag_counters: drain.refresh_dag_counters,
            snapshot: manager.state.snapshot(),
            error_code: drain.error_code,
        })
    }

    pub(crate) fn ensure_finalization_action(
        &self,
        cursor: u32,
        expected_action: PbftFinalizationRuntimeAction,
    ) -> Result<()> {
        let manager = self.manager_state();
        let session = manager
            .finalization_runtime_session
            .as_ref()
            .context("PBFT_APPLICATION_FINALIZATION_SESSION_MISSING")?;
        let step = crate::pbft::finalization::next_pbft_finalization_runtime_action(session);
        ensure!(
            step.runtime_status == crate::pbft::finalization::PbftFinalizationRuntimeStatus::Active
                && step.has_action
                && step.action_index == cursor
                && step.action == Some(expected_action),
            "PBFT_APPLICATION_FINALIZATION_STALE_EFFECT"
        );
        Ok(())
    }

    /// Starts or resumes one PBFT finalization executor under native ownership.
    ///
    /// The application root acquires the manager serialization domain, invokes
    /// the complete lock-held start/resume task against the supplied native
    /// DAG/transaction sibling, and captures the compatibility snapshot before
    /// releasing the manager lock. The first external action is returned as a
    /// typed boundary; no C++ callback occurs while native locks are held.
    ///
    /// Operational errors and terminal outcomes clear retained executor state
    /// inside the manager task. Active boundaries retain their plan, cursor,
    /// authenticated reward-reset generation, and prepared sortition request.
    pub fn start_finalization_executor(
        &self,
        dag_transaction_service: &crate::dag_transaction_service::DagTransactionService,
        request: PbftFinalizationExecutorStartRequest,
    ) -> Result<PbftFinalizationExecutorBoundary> {
        ensure!(
            !self.execution_guard.as_ref().is_some_and(|guard| {
                guard.requires_validation(request.plan.storage_write_intent.block_period.into())
            }),
            "PBFT_CERTIFIED_EXECUTION_PREFLIGHT_UNAVAILABLE"
        );
        let mut manager = self.manager_state();
        let drain = manager.start_finalization_executor(
            dag_transaction_service,
            self.verified_votes(),
            request,
        )?;
        Ok(PbftFinalizationExecutorBoundary {
            next_step: drain.next_step,
            cleared_anchor_dag_cache: drain.cleared_anchor_dag_cache,
            has_snapshot: drain.has_snapshot,
            expired_dag_hashes: drain.expired_dag_hashes,
            refresh_dag_counters: drain.refresh_dag_counters,
            snapshot: manager.state.snapshot(),
            error_code: drain.error_code,
        })
    }

    /// Reports failure of the current external finalization leaf.
    ///
    /// The manager validates the echoed cursor, records the supplied external
    /// status and error, clears the terminal session, and captures the coherent
    /// compatibility snapshot before releasing its lock.
    pub fn fail_finalization_external_effect(
        &self,
        cursor: u32,
        status: u8,
        error_code: String,
    ) -> Result<PbftFinalizationExecutorBoundary> {
        self.run_finalization_executor_task(|manager| {
            let step = manager.fail_finalization_external_effect(cursor, status, error_code)?;
            manager.continue_finalization_executor_from_step(step)
        })
    }

    /// Advances the finalized DAG-order external leaf.
    ///
    /// Rust derives the expected action and accepted write intent, performs
    /// native finalized-order mutation, drains subsequent manager-owned actions,
    /// and returns the next external boundary under one manager lock.
    pub fn advance_finalization_dag_order(
        &self,
        dag_transaction_service: &crate::dag_transaction_service::DagTransactionService,
        cursor: u32,
    ) -> Result<PbftFinalizationExecutorBoundary> {
        self.run_finalization_executor_task(|manager| {
            let (step, expired_dag_hashes, refresh_dag_counters) =
                manager.advance_finalization_set_dag_order(dag_transaction_service, cursor)?;
            let mut drain = manager.continue_finalization_executor_from_step(step)?;
            drain.expired_dag_hashes = expired_dag_hashes;
            drain.refresh_dag_counters = refresh_dag_counters;
            Ok(drain)
        })
    }

    /// Commits native sortition state and advances finalization.
    ///
    /// Manager-before-sortition lock order is retained. The prepared request is
    /// consumed exactly once, validated against live sortition facts, followed
    /// by native owned-action draining and terminal cleanup.
    pub fn advance_finalization_sortition_commit(
        &self,
        dag_transaction_service: &crate::dag_transaction_service::DagTransactionService,
        cursor: u32,
    ) -> Result<PbftFinalizationExecutorBoundary> {
        self.run_finalization_executor_task(|manager| {
            let step =
                manager.advance_finalization_sortition_commit(dag_transaction_service, cursor)?;
            manager.continue_finalization_executor_from_step(step)
        })
    }

    /// Commits the native reward-vote cursor and advances finalization.
    ///
    /// The PBFT root composes its manager and verified-vote siblings in fixed
    /// order, validates reset provenance, drains manager-owned actions, and
    /// returns only the next external boundary.
    pub fn advance_finalization_reward_votes_reset(
        &self,
        cursor: u32,
    ) -> Result<PbftFinalizationExecutorBoundary> {
        self.run_finalization_executor_task(|manager| {
            let step =
                manager.advance_finalization_reward_votes_reset(self.verified_votes(), cursor)?;
            manager.continue_finalization_executor_from_step(step)
        })
    }

    /// Applies finalized transaction status and advances finalization.
    ///
    /// The PBFT root composes manager-before-DAG/transaction ownership while
    /// C++ supplies only the retained external-EVM account nonce facts.
    pub fn advance_finalization_transaction_status(
        &self,
        dag_transaction_service: &crate::dag_transaction_service::DagTransactionService,
        cursor: u32,
        retention_window: u64,
        account_nonce_facts: Vec<crate::transaction_service::TransactionServiceAccountNonceFact>,
    ) -> Result<PbftFinalizationExecutorBoundary> {
        self.run_finalization_executor_task(|manager| {
            let step = manager.advance_finalization_transaction_status(
                dag_transaction_service,
                cursor,
                retention_window,
                account_nonce_facts,
            )?;
            manager.continue_finalization_executor_from_step(step)
        })
    }

    /// Reports successful FinalChain/EVM dispatch and advances finalization.
    ///
    /// Only the observed FinalChain height crosses this boundary. Rust derives
    /// blocks-per-year and every manager-owned identity from the retained plan.
    pub fn advance_finalization_final_chain_dispatch(
        &self,
        cursor: u32,
        last_block: u64,
    ) -> Result<PbftFinalizationExecutorBoundary> {
        self.run_finalization_executor_task(|manager| {
            let step =
                manager.advance_finalization_live_mutation(cursor, |action, write_set| {
                    let mut report = base_owned_finalization_live_report(action, write_set);
                    report.final_chain_dispatched = true;
                    report.final_chain_blocks_per_year = write_set.blocks_per_year;
                    report.final_chain_last_block = last_block;
                    report
                })?;
            manager.continue_finalization_executor_from_step(step)
        })
    }

    /// Reports pillar post-processing facts and advances finalization.
    ///
    /// The manager period is sampled under the same serialization lock as
    /// cursor validation. Rust derives the processed period from its retained
    /// plan; callers supply only the request period observed at the pillar leaf.
    pub fn advance_finalization_pillar_post_processing(
        &self,
        cursor: u32,
        request_period: u64,
    ) -> Result<PbftFinalizationExecutorBoundary> {
        self.run_finalization_executor_task(|manager| {
            let manager_period = manager.state.snapshot().period;
            let step =
                manager.advance_finalization_live_mutation(cursor, |action, write_set| {
                    let mut report = base_owned_finalization_live_report(action, write_set);
                    report.manager_period = manager_period;
                    report.pillar_processed_period = write_set.block_period;
                    report.pillar_request_period = request_period;
                    report
                })?;
            manager.continue_finalization_executor_from_step(step)
        })
    }

    /// Reports the native period-cleanup result and advances finalization.
    ///
    /// The resulting manager period is read from the lock-held native snapshot;
    /// action identity, cursor validation, owned draining, cleanup, and
    /// boundary capture remain native.
    pub fn advance_finalization_advance_period(
        &self,
        cursor: u32,
    ) -> Result<PbftFinalizationExecutorBoundary> {
        self.run_finalization_executor_task(|manager| {
            let manager_period = manager.state.snapshot().period;
            let step =
                manager.advance_finalization_live_mutation(cursor, |action, write_set| {
                    let mut report = base_owned_finalization_live_report(action, write_set);
                    report.manager_period = manager_period;
                    report
                })?;
            manager.continue_finalization_executor_from_step(step)
        })
    }

    /// Executes the complete native period transition before acknowledging the
    /// finalization executor action.
    ///
    /// The finalized period is reset to round one, the delayed executed flag is
    /// durably cleared, period-scoped vote/proposal state is atomically cleaned,
    /// and only then is the executor cursor reported with the new manager period.
    pub fn advance_period_after_finalization(
        &self,
        cursor: u32,
        finalized_period: u64,
    ) -> Result<PbftFinalizationExecutorBoundary> {
        let new_period = finalized_period
            .checked_add(1)
            .context("PBFT_APPLICATION_FINALIZATION_PERIOD_OVERFLOW")?;
        let reset = self.reset_consensus_for_period(new_period, 1)?;
        ensure!(
            reset.status == PbftLifecycleActionStatus::Applied,
            "PBFT_APPLICATION_FINALIZATION_RESET_REJECTED:{}",
            reset.error_code
        );
        let executed = self.apply_executed_block_reset();
        ensure!(
            executed.status == PbftManagerTransitionStorageStatus::Applied,
            "PBFT_APPLICATION_FINALIZATION_EXECUTED_RESET_REJECTED:{}",
            executed.error_code
        );
        let snapshot = self.apply_period_advance(new_period)?;
        ensure!(
            snapshot.period == new_period,
            "PBFT_APPLICATION_FINALIZATION_PERIOD_NOT_ADVANCED"
        );
        self.advance_finalization_advance_period(cursor)
    }
}
