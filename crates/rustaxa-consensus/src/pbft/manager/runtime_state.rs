//! Maintains the manager cursor, DAG payload cache, and lifecycle plan state.

use super::*;

impl PbftManagerRuntime {
    pub(crate) fn prepare_owner_period_successor(&self) -> Self {
        Self {
            snapshot: self.snapshot.clone(),
            cached_candidate_dag_payloads: BTreeMap::new(),
            policy: self.policy,
            last_committed_reset: self.last_committed_reset,
            startup_step: self.startup_step,
        }
    }

    /// Creates a runtime from an already accepted startup snapshot.
    pub fn new(snapshot: PbftManagerRuntimeSnapshot) -> Self {
        Self {
            snapshot,
            cached_candidate_dag_payloads: BTreeMap::new(),
            policy: PbftManagerLifecyclePolicy::default(),
            last_committed_reset: None,
            startup_step: None,
        }
    }

    /// Returns the current Rust-owned scalar snapshot.
    pub fn snapshot(&self) -> PbftManagerRuntimeSnapshot {
        self.snapshot.clone()
    }

    pub(crate) fn persist_prepared_startup_step(&mut self, storage: &Storage) -> Result<()> {
        let Some(step) = self.startup_step else {
            return Ok(());
        };
        let pbft = storage.pbft();
        anyhow::ensure!(
            pbft.manager_field(PBFT_MGR_FIELD_ROUND)? == step.stored_round
                && pbft.manager_field(PBFT_MGR_FIELD_STEP)? == step.stored_step,
            "PBFT_MANAGER_STARTUP_CURSOR_CHANGED"
        );
        pbft.write_manager_field(PBFT_MGR_FIELD_STEP, step.step)?;
        self.startup_step = None;
        self.snapshot.persist_normalized_step = false;
        Ok(())
    }

    pub(crate) fn set_block_propagation_ms(&mut self, bounds: Option<(u32, u32)>) {
        self.policy.block_propagation_ms = bounds;
    }

    fn round_deadline_ms(&self, lambda_ms: u64) -> u64 {
        let Some((first_round_ms, later_round_ms)) = self.policy.block_propagation_ms else {
            return self.policy.deadline_ms;
        };
        let propagation_ms = if self.snapshot.period < self.policy.cacti_block {
            0
        } else if self.snapshot.round == 1 {
            first_round_ms
        } else {
            later_round_ms
        };
        lambda_ms.saturating_mul(4).max(u64::from(propagation_ms))
    }

    /// Returns the native deadline policy used by state-action composition.
    ///
    /// The values stay crate-private because callers should request a composed
    /// application task instead of rebuilding manager facts themselves.
    pub(crate) fn state_action_timing_policy(&self) -> (u64, u64) {
        (
            self.round_deadline_ms(self.snapshot.current_round_lambda_ms),
            self.policy.polling_interval_ms,
        )
    }

    #[cfg(test)]
    /// Sets the scalar period for cross-module application-boundary fixtures.
    pub(crate) fn set_period_for_test(&mut self, period: u64) {
        self.snapshot.period = period;
    }

    /// Plans a lifecycle transition from authoritative runtime cursor fields.
    pub fn plan_lifecycle_transition(
        &self,
        request: PbftManagerLifecycleTransitionRequest,
    ) -> PbftManagerTransitionPlan {
        let next_step = match request.kind {
            PbftManagerTransitionKind::ResetConsensus => 1,
            PbftManagerTransitionKind::DelayCertifyPoll
            | PbftManagerTransitionKind::DelayFinishPoll => self.snapshot.step,
            _ => self.snapshot.step.saturating_add(1),
        };
        let needs_network_step = next_step >= self.policy.max_steps && next_step % 2 == 1;
        if needs_network_step != request.has_network_next_voting_step {
            return reject_transition_plan(
                PbftManagerTransitionStatus::InvalidFact,
                request.kind,
                "PBFT_MANAGER_TRANSITION_NETWORK_STEP_PRESENCE_MISMATCH",
            );
        }
        let cacti_hardfork = request.target_period >= self.policy.cacti_block;
        let target_round_lambda_ms = if request.target_round == 1 {
            u64::from(self.snapshot.dynamic_lambda_ms)
        } else {
            self.policy.cacti_lambda_default_ms
        };
        transition::plan_with_deadline(
            PbftManagerTransitionFact {
                kind: request.kind,
                period: request.target_period,
                round: self.snapshot.round,
                step: self.snapshot.step,
                target_round: request.target_round,
                current_round_lambda_ms: self.snapshot.current_round_lambda_ms,
                target_round_lambda_ms,
                default_lambda_ms: self.policy.genesis_lambda_ms,
                max_exponential_lambda_ms: self.policy.max_exponential_lambda_ms,
                max_steps: self.policy.max_steps,
                network_next_voting_step: request.network_next_voting_step,
                deadline_ms: self.policy.deadline_ms,
                polling_interval_ms: self.policy.polling_interval_ms,
                next_step_time_ms: self.snapshot.next_step_time_ms,
                cacti_hardfork,
                has_cert_voted_block: self.snapshot.has_cert_voted_block,
                executed_pbft_block: self.snapshot.executed_pbft_block,
            },
            |lambda_ms| self.round_deadline_ms(lambda_ms),
        )
    }

    /// Returns whether Rust owns a validated candidate payload for an anchor.
    ///
    /// Inputs:
    /// - `anchor_hash`: PBFT pivot DAG block hash used as the materialized DAG-order cache key.
    ///
    /// Outputs:
    /// - `true` when native preparation published the complete canonical block
    ///   and non-finalized-transaction payload for the anchor.
    ///
    /// Invariants and edge behavior:
    /// - Rust owns both cache identity and payload bytes. External consumers may
    ///   clone the payload but cannot report or mutate cache membership.
    /// - The zero hash is treated like any other key, though candidate planning
    ///   bypasses DAG preparation for null anchors.
    pub fn has_cached_anchor_dag_order(&self, anchor_hash: H256) -> bool {
        self.cached_candidate_dag_payloads
            .contains_key(&anchor_hash)
    }

    /// Returns the number of native candidate DAG payloads.
    ///
    /// Outputs:
    /// - Count of validated anchor payloads retained by the manager runtime.
    ///
    /// Invariants and edge behavior:
    /// - Payloads are process-local and intentionally not durable. Finalization
    ///   validation uses this count to prove period-scoped cleanup completed.
    pub fn cached_anchor_dag_order_count(&self) -> u64 {
        self.cached_candidate_dag_payloads.len() as u64
    }

    /// Publishes a fully prepared candidate payload under its anchor key.
    ///
    /// Re-publishing an existing anchor is idempotent and preserves the first
    /// validated payload, so concurrent preparations cannot change an anchor's
    /// cache identity after publication.
    pub fn cache_candidate_dag_payload(
        &mut self,
        anchor_hash: H256,
        payload: crate::dag_service::DagRuntimeNonFinalizedSyncPayload,
    ) -> PbftManagerRuntimeSnapshot {
        self.cached_candidate_dag_payloads
            .entry(anchor_hash)
            .or_insert(payload);
        self.snapshot.status = PbftManagerStartupRestoreStatus::Ready;
        self.snapshot.error_code.clear();
        self.snapshot.clone()
    }

    /// Clones one cached candidate payload for an external leaf consumer.
    pub fn cached_candidate_dag_payload(
        &self,
        anchor_hash: H256,
    ) -> Option<crate::dag_service::DagRuntimeNonFinalizedSyncPayload> {
        self.cached_candidate_dag_payloads
            .get(&anchor_hash)
            .cloned()
    }

    /// Clears all Rust-owned candidate DAG payloads.
    ///
    /// Outputs:
    /// - Returns the current runtime snapshot for bridge consistency. Scalar PBFT manager fields
    ///   are unchanged.
    ///
    /// Invariants and edge behavior:
    /// - The existing native `ClearAnchorDagCache` finalization action invokes
    ///   this operation; no external cache-clear report is required.
    pub fn clear_cached_anchor_dag_order(&mut self) -> PbftManagerRuntimeSnapshot {
        self.cached_candidate_dag_payloads.clear();
        self.snapshot.status = PbftManagerStartupRestoreStatus::Ready;
        self.snapshot.error_code.clear();
        self.snapshot.clone()
    }

    /// Advances the Rust-owned scalar cursor after transition storage commits.
    ///
    /// The caller must only invoke this after the corresponding Rust storage
    /// batch has been committed. Rejected plans are ignored so storage failure
    /// cannot move the in-memory Rust cursor ahead of durable state.
    pub fn apply_committed_transition(&mut self, plan: &PbftManagerTransitionPlan) {
        if plan.status != PbftManagerTransitionStatus::Ready {
            return;
        }

        self.snapshot.status = PbftManagerStartupRestoreStatus::Ready;
        self.snapshot.state = plan.new_state;
        self.snapshot.round = plan.new_round;
        self.snapshot.step = plan.new_step;
        self.snapshot.current_round_lambda_ms = plan.current_round_lambda_ms;
        self.snapshot.next_step_time_ms = plan.next_step_time_ms;
        self.snapshot.persist_normalized_step = false;
        self.snapshot.reset_second_finish_start = plan.reset_second_finish_start;
        self.snapshot.error_code.clear();
        if plan.reset_next_voted_statuses {
            self.snapshot.already_next_voted_value = false;
            self.snapshot.already_next_voted_null = false;
        }
        if plan.reset_broadcast_counters {
            self.snapshot.broadcast_votes_counter = 1;
            self.snapshot.rebroadcast_votes_counter = 1;
        }
        if plan.remove_cert_voted_block {
            self.snapshot.has_cert_voted_block = false;
            self.snapshot.cert_voted_block_period = 0;
            self.snapshot.cert_voted_block_round = 0;
            self.snapshot.cert_voted_block_hash = H256::zero();
        }
    }
}
