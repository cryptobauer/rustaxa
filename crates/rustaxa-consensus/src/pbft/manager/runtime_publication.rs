//! Publishes manager changes after durable state has been committed.

use super::*;

impl PbftManagerRuntime {
    /// Records provenance and follow-up flags for a just-committed reset transition.
    pub fn record_committed_reset(&mut self, target_period: u64, plan: &PbftManagerTransitionPlan) {
        self.last_committed_reset = (plan.status == PbftManagerTransitionStatus::Ready
            && plan.kind == PbftManagerTransitionKind::ResetConsensus
            && target_period > self.snapshot.period)
            .then_some(PbftManagerCommittedReset {
                target_period,
                reset_executed_block_follow_up: plan.reset_executed_block_status,
                reset_current_round_timer: plan.reset_current_round_start,
            });
    }

    /// Plans post-reset period advancement only from immediately committed reset provenance.
    pub fn plan_advance_period_after_reset(
        &self,
        finalized_chain_size: u64,
    ) -> PbftManagerAdvancePeriodPlan {
        let Some(reset) = self.last_committed_reset else {
            return rejected_advance_period_plan("PBFT_MANAGER_ADVANCE_PERIOD_RESET_NOT_COMMITTED");
        };
        if finalized_chain_size == 0 {
            return rejected_advance_period_plan("PBFT_MANAGER_ADVANCE_PERIOD_EMPTY_CHAIN");
        }
        if reset.target_period != finalized_chain_size.saturating_add(1) {
            return rejected_advance_period_plan(
                "PBFT_MANAGER_ADVANCE_PERIOD_RESET_PERIOD_MISMATCH",
            );
        }
        plan_pbft_manager_advance_period_after_reset(
            finalized_chain_size,
            reset.reset_executed_block_follow_up,
            reset.reset_current_round_timer,
        )
    }

    /// Publish this reset only after finalization and the durable executed-block reset.
    pub fn apply_committed_executed_block_reset(&mut self) {
        self.snapshot.status = PbftManagerStartupRestoreStatus::Ready;
        self.snapshot.executed_pbft_block = false;
        self.snapshot.error_code.clear();
    }

    /// Publish the executed flag from the accepted plan only after the corresponding
    /// storage stage succeeds.
    pub fn apply_committed_finalization_executed_status(
        &mut self,
        executed_pbft_status: bool,
    ) -> PbftManagerRuntimeSnapshot {
        self.snapshot.status = PbftManagerStartupRestoreStatus::Ready;
        self.snapshot.executed_pbft_block = executed_pbft_status;
        self.snapshot.error_code.clear();
        self.snapshot.clone()
    }

    /// Publish a next-vote status only after persistence. The storage operation rejects
    /// unknown identifiers, which this method ignores.
    pub fn apply_committed_next_voted_status(&mut self, status: u8) {
        match status {
            PBFT_MGR_STATUS_NEXT_VOTED_SOFT_VALUE => {
                self.snapshot.already_next_voted_value = true;
            }
            PBFT_MGR_STATUS_NEXT_VOTED_NULL_BLOCK_HASH => {
                self.snapshot.already_next_voted_null = true;
            }
            _ => return,
        }
        self.snapshot.status = PbftManagerStartupRestoreStatus::Ready;
        self.snapshot.error_code.clear();
    }

    /// Publish an absolute round or step only after persistence. Other fields are ignored.
    pub fn apply_committed_cursor_field(&mut self, field: u8, value: u32) {
        match field {
            PBFT_MGR_FIELD_ROUND => self.snapshot.round = u64::from(value),
            PBFT_MGR_FIELD_STEP => self.snapshot.step = u64::from(value),
            _ => return,
        }
        self.snapshot.status = PbftManagerStartupRestoreStatus::Ready;
        self.snapshot.error_code.clear();
    }

    /// Publish the adjusted lambda and accumulator only after the storage stage succeeds. A
    /// round cannot use a zero lambda.
    pub fn apply_committed_dynamic_lambda(
        &mut self,
        rounds_count_dynamic_lambda: u32,
        dynamic_lambda_ms: u32,
    ) -> PbftManagerRuntimeSnapshot {
        if dynamic_lambda_ms == 0 {
            let mut rejected = self.snapshot.clone();
            rejected.status = PbftManagerStartupRestoreStatus::InvalidFact;
            rejected.error_code = "PBFT_MANAGER_DYNAMIC_LAMBDA_ZERO".to_string();
            return rejected;
        }
        self.snapshot.status = PbftManagerStartupRestoreStatus::Ready;
        self.snapshot.rounds_count_dynamic_lambda = rounds_count_dynamic_lambda;
        self.snapshot.dynamic_lambda_ms = dynamic_lambda_ms;
        self.snapshot.error_code.clear();
        self.snapshot.clone()
    }

    /// Broadcast counters are process-local and start at one. A zero value rejects the
    /// update without changing the current snapshot.
    pub fn apply_committed_broadcast_counters(
        &mut self,
        broadcast_votes_counter: u32,
        rebroadcast_votes_counter: u32,
        broadcast_reward_votes_counter: u32,
        rebroadcast_reward_votes_counter: u32,
    ) -> PbftManagerRuntimeSnapshot {
        if broadcast_votes_counter == 0
            || rebroadcast_votes_counter == 0
            || broadcast_reward_votes_counter == 0
            || rebroadcast_reward_votes_counter == 0
        {
            let mut rejected = self.snapshot.clone();
            rejected.status = PbftManagerStartupRestoreStatus::InvalidFact;
            rejected.error_code = "PBFT_MANAGER_BROADCAST_COUNTER_ZERO".to_string();
            return rejected;
        }
        self.snapshot.status = PbftManagerStartupRestoreStatus::Ready;
        self.snapshot.broadcast_votes_counter = broadcast_votes_counter;
        self.snapshot.rebroadcast_votes_counter = rebroadcast_votes_counter;
        self.snapshot.broadcast_reward_votes_counter = broadcast_reward_votes_counter;
        self.snapshot.rebroadcast_reward_votes_counter = rebroadcast_reward_votes_counter;
        self.snapshot.error_code.clear();
        self.snapshot.clone()
    }

    /// Persist the cert-voted block before publishing its identity here. A zero period or
    /// round leaves the runtime unchanged.
    pub fn apply_committed_cert_voted_block(
        &mut self,
        period: u64,
        round: u64,
        block_hash: H256,
    ) -> PbftManagerRuntimeSnapshot {
        if period == 0 || round == 0 {
            let mut rejected = self.snapshot.clone();
            rejected.status = PbftManagerStartupRestoreStatus::InvalidFact;
            rejected.error_code = "PBFT_MANAGER_CERT_VOTED_METADATA_INVALID_CURSOR".to_string();
            return rejected;
        }
        self.snapshot.status = PbftManagerStartupRestoreStatus::Ready;
        self.snapshot.has_cert_voted_block = true;
        self.snapshot.cert_voted_block_period = period;
        self.snapshot.cert_voted_block_round = round;
        self.snapshot.cert_voted_block_hash = block_hash;
        self.snapshot.error_code.clear();
        self.snapshot.clone()
    }

    /// Publish a strictly greater period that matches the committed reset. Success consumes
    /// the reset.
    pub fn apply_committed_period_advance(
        &mut self,
        new_period: u64,
    ) -> PbftManagerRuntimeSnapshot {
        if new_period <= self.snapshot.period {
            let mut rejected = self.snapshot.clone();
            rejected.status = PbftManagerStartupRestoreStatus::InvalidFact;
            rejected.error_code = "PBFT_MANAGER_ADVANCE_PERIOD_NON_INCREASING_PERIOD".to_string();
            return rejected;
        }
        let Some(reset) = self.last_committed_reset else {
            let mut rejected = self.snapshot.clone();
            rejected.status = PbftManagerStartupRestoreStatus::InvalidFact;
            rejected.error_code = "PBFT_MANAGER_ADVANCE_PERIOD_RESET_NOT_COMMITTED".to_string();
            return rejected;
        };
        if reset.target_period != new_period {
            let mut rejected = self.snapshot.clone();
            rejected.status = PbftManagerStartupRestoreStatus::InvalidFact;
            rejected.error_code = "PBFT_MANAGER_ADVANCE_PERIOD_RESET_PERIOD_MISMATCH".to_string();
            return rejected;
        }
        self.snapshot.status = PbftManagerStartupRestoreStatus::Ready;
        self.snapshot.period = new_period;
        self.snapshot.error_code.clear();
        self.last_committed_reset = None;
        self.snapshot.clone()
    }
}
