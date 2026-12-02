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

    /// Records the delayed executed-block status reset after persistence.
    ///
    /// Reset-consensus plans keep the legacy wait-for-finalization ordering for
    /// the durable `ExecutedBlock` manager status. The bridge calls this only
    /// after that Rust storage write succeeds, so later C++ mirror updates are
    /// sourced from an authoritative Rust runtime snapshot instead of a stale
    /// pre-reset flag.
    pub fn apply_committed_executed_block_reset(&mut self) {
        self.snapshot.status = PbftManagerStartupRestoreStatus::Ready;
        self.snapshot.executed_pbft_block = false;
        self.snapshot.error_code.clear();
    }

    /// Records the executed-PBFT status selected by an accepted finalization plan.
    ///
    /// Inputs:
    /// - `executed_pbft_status`: final live manager flag from the Rust
    ///   finalization storage-write intent.
    ///
    /// Outputs:
    /// - Returns the updated Rust-owned runtime snapshot for compatibility
    ///   mirror hydration.
    ///
    /// Invariants and edge behavior:
    /// - This does not write storage. The finalization runtime must persist the
    ///   executed-status stage before reporting the `SetExecutedFlag` action.
    /// - C++ must not derive this flag from sidecar state; the accepted Rust
    ///   finalization intent is the source of truth.
    pub fn apply_committed_finalization_executed_status(
        &mut self,
        executed_pbft_status: bool,
    ) -> PbftManagerRuntimeSnapshot {
        self.snapshot.status = PbftManagerStartupRestoreStatus::Ready;
        self.snapshot.executed_pbft_block = executed_pbft_status;
        self.snapshot.error_code.clear();
        self.snapshot.clone()
    }

    /// Records a committed next-vote status after Rust storage persistence.
    ///
    /// Inputs:
    /// - `status`: stable PBFT manager status id for the next-voted soft value
    ///   or next-voted null-block-hash flag.
    ///
    /// Outputs:
    /// - Updates the matching runtime snapshot flag and clears the restore
    ///   error code.
    ///
    /// Invariants and edge behavior:
    /// - Callers must persist the matching status row before invoking this
    ///   method, so the long-lived runtime never advances ahead of durable
    ///   storage.
    /// - Unsupported status ids are ignored here because
    ///   `apply_next_voted_status_storage` rejects them before the bridge calls
    ///   this method.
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

    /// Records a committed PBFT manager cursor field after Rust storage persistence.
    ///
    /// Inputs:
    /// - `field`: stable PBFT manager field id for round or step.
    /// - `value`: durable cursor value that was just written to storage.
    ///
    /// Outputs:
    /// - Updates the matching runtime snapshot field and clears the restore
    ///   error code.
    ///
    /// Invariants and edge behavior:
    /// - Callers must persist the matching field row before invoking this
    ///   method, so the long-lived runtime never advances ahead of durable
    ///   storage.
    /// - Unsupported fields are ignored here because
    ///   `apply_pbft_manager_cursor_field_storage` rejects them before the
    ///   bridge calls this method.
    pub fn apply_committed_cursor_field(&mut self, field: u8, value: u32) {
        match field {
            PBFT_MGR_FIELD_ROUND => self.snapshot.round = u64::from(value),
            PBFT_MGR_FIELD_STEP => self.snapshot.step = u64::from(value),
            _ => return,
        }
        self.snapshot.status = PbftManagerStartupRestoreStatus::Ready;
        self.snapshot.error_code.clear();
    }

    /// Records a committed dynamic-lambda storage stage in the runtime snapshot.
    ///
    /// Inputs:
    /// - `rounds_count_dynamic_lambda` is the durable post-adjust accumulator
    ///   written by the Rust finalization storage stage.
    /// - `dynamic_lambda_ms` is the durable post-adjust PBFT manager lambda
    ///   written by the same stage.
    ///
    /// Outputs:
    /// - Updates the runtime snapshot so later transition facts and public
    ///   compatibility mirrors source dynamic-lambda state from Rust runtime
    ///   state rather than C++ mirror fields.
    ///
    /// Invariants and edge behavior:
    /// - Callers must invoke this only after the Rust-owned finalization
    ///   storage stage has been accepted, so the runtime snapshot never
    ///   advances ahead of durable dynamic-lambda state.
    /// - Zero dynamic lambda values are ignored because startup restore rejects
    ///   missing Cacti dynamic-lambda state and transition lambda calculations
    ///   require a nonzero round-one lambda.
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

    /// Records committed broadcast counter state in the runtime snapshot.
    ///
    /// Inputs:
    /// - The four counters are the next values produced by the Rust broadcast
    ///   planner/report contract or by Rust-planned compatibility reset effects
    ///   such as force-broadcast and reward-vote counter reset.
    ///
    /// Outputs:
    /// - Updates the runtime snapshot and returns it for C++ compatibility
    ///   mirror hydration.
    ///
    /// Invariants and edge behavior:
    /// - Counters are live runtime state, not durable PBFT manager storage.
    /// - Zero counters are rejected because broadcast planning treats zero as
    ///   malformed input and legacy counters are one-based.
    /// - Rejected updates leave the previous runtime snapshot unchanged and
    ///   return an invalid snapshot with a stable error code.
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

    /// Records committed cert-voted block metadata in the runtime snapshot.
    ///
    /// Inputs:
    /// - `period` and `round` identify the PBFT manager cursor that produced
    ///   the cert vote.
    /// - `block_hash` identifies the live compatibility block sidecar C++ may
    ///   still materialize for vote placement and proposed-block APIs.
    ///
    /// Outputs:
    /// - Updates the runtime snapshot and returns it for compatibility mirror
    ///   hydration.
    ///
    /// Invariants and edge behavior:
    /// - The durable cert-voted recovery payload must be written before this
    ///   method is called for newly produced cert votes.
    /// - The runtime owns only compact metadata; C++ remains the temporary
    ///   owner of `PbftBlock` materialization until proposed-block sidecars
    ///   move to Rust.
    /// - Zero period or round values are rejected and leave the runtime
    ///   unchanged.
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

    /// Records a completed Rust-planned period advance.
    ///
    /// Inputs:
    /// - `new_period`: PBFT period produced by the runtime-owned
    ///   `plan_advance_period_after_reset` operation.
    ///
    /// Outputs:
    /// - Updates the Rust-owned runtime period after the C++ executor has
    ///   completed the ordered advance-period effects.
    ///
    /// Invariants and edge behavior:
    /// - `new_period` must be strictly greater than the current runtime period;
    ///   invalid reports leave the snapshot unchanged and return an invalid
    ///   snapshot with a stable error code.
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
