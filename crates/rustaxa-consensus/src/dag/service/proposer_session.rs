//! Starts, reports and cancels proposer sessions against the current DAG frontier.

use super::*;

pub(super) fn proposer_session_step(session: &DagProposerSession) -> DagProposerSessionStep {
    DagProposerSessionStep {
        status: session.status,
        action: session.action,
        reason_code: session.reason_code,
        return_value: session.return_value,
        update_retry_state: session.update_retry_state,
        next_last_propose_level: session.next_last_propose_level,
        next_retry_count: session.next_retry_count,
        frontier_pivot: session.attempt.frontier.pivot,
        proposal_level: session.attempt.proposal_level,
        proposal_period: session.attempt.proposal_period,
        last_finalized_period: session.attempt.last_finalized_period,
        vrf_input: session.attempt.vrf_input.clone(),
        vrf_proof: session.vrf_proof.clone(),
        vote_count: session.attempt.vote_count,
        max_vote_count: session.attempt.max_vote_count,
        vdf_difficulty: session.attempt.vdf_difficulty,
        sortition_params: session.sortition_params,
        vdf_stale: session.attempt.vdf_stale,
        old_proposal: session.attempt.old_proposal,
        vdf_message: session.vdf_message.clone(),
        selected_transaction_hashes: session.selected_transaction_hashes.clone(),
        selected_transactions: if matches!(session.action, DagProposerSessionAction::AddBlock) {
            session.selected_transactions.clone()
        } else {
            Vec::new()
        },
        signing_hash: session
            .unsigned_intent
            .as_ref()
            .map_or_else(H256::zero, |intent| intent.signing_hash),
        signed_intent: session.signed_intent.clone(),
        record_proposed_block: session.record_proposed_block,
        error_code: session.error_code.clone(),
    }
}

pub(super) fn proposer_session_not_started_step() -> DagProposerSessionStep {
    DagProposerSessionStep {
        status: DAG_PROPOSER_SESSION_STATUS_INVALID_REPORT,
        action: DagProposerSessionAction::Complete,
        reason_code: crate::dag::DAG_PROPOSER_REASON_OK,
        return_value: false,
        update_retry_state: false,
        next_last_propose_level: 0,
        next_retry_count: 0,
        frontier_pivot: H256::zero(),
        proposal_level: 0,
        proposal_period: 0,
        last_finalized_period: 0,
        vrf_input: Vec::new(),
        vrf_proof: Vec::new(),
        vote_count: 0,
        max_vote_count: 0,
        vdf_difficulty: 0,
        sortition_params: empty_sortition_params(),
        vdf_stale: false,
        old_proposal: false,
        vdf_message: Vec::new(),
        selected_transaction_hashes: Vec::new(),
        selected_transactions: Vec::new(),
        signing_hash: H256::zero(),
        signed_intent: None,
        record_proposed_block: false,
        error_code: "DAG_PROPOSER_SESSION_NOT_STARTED".to_string(),
    }
}

pub(super) fn proposer_session_not_started_step_boxed() -> Box<DagProposerSessionStep> {
    Box::new(proposer_session_not_started_step())
}

pub(super) fn finish_proposer_session_step(
    state: &mut DagServiceState,
    session_id: u64,
    step: DagProposerSessionStep,
) -> DagProposerSessionStep {
    if step.status == DAG_PROPOSER_SESSION_STATUS_ACTIVE {
        return step;
    }
    if step.update_retry_state
        && let Some(session) = state.proposer_sessions.get(&session_id)
        && let Some(retry_state) = state.proposer_retry_states.get_mut(&session.retry_key)
    {
        retry_state.last_propose_level = step.next_last_propose_level;
        retry_state.retry_count = step.next_retry_count;
    }
    state.proposer_sessions.remove(&session_id);
    step
}

pub(super) fn invalid_dag_proposer_report(
    session: &mut DagProposerSession,
    error_code: &str,
) -> DagProposerSessionStep {
    session.action = DagProposerSessionAction::Complete;
    session.status = DAG_PROPOSER_SESSION_STATUS_INVALID_REPORT;
    session.return_value = false;
    session.error_code = error_code.to_string();
    proposer_session_step(session)
}

#[allow(
    clippy::too_many_arguments,
    reason = "The session supplies separate graph, sortition, and transaction inputs to preparation."
)]
pub(super) fn domain_attempt_preparation_input(
    input: &DagProposerSessionBeginInput,
    transaction_observation: DagProposerTransactionObservation,
    observation: &DagProposerObservation,
    last_finalized_period: u64,
    authorization_facts: DagDposAuthorizationFacts,
    last_propose_level: u64,
    retry_count: u64,
) -> DagProposerAttemptPreparationInput {
    DagProposerAttemptPreparationInput {
        transaction_pool_size: transaction_observation.transaction_pool_size,
        non_finalized_transaction_count: transaction_observation.non_finalized_transaction_count,
        max_non_finalized_transactions: input.max_non_finalized_transactions,
        frontier: observation.frontier.clone(),
        proposal_period_found: observation.proposal_period_found,
        proposal_period: observation.proposal_period,
        last_finalized_period,
        dag_expiry_level_limit: input.dag_expiry_level_limit,
        period_block_hash_found: observation.period_block_hash_found,
        period_block_hash: observation.period_block_hash,
        wallet_vrf_public_key: input.wallet_vrf_public_key,
        authorization_facts: DagDposAuthorizationFacts {
            vrf_key: authorization_facts.vrf_key,
            vrf_key_found: authorization_facts.vrf_key_found,
            sender_eligible_vote_count: authorization_facts.sender_eligible_vote_count,
            vdf_sortition_max_vote_count: authorization_facts.vdf_sortition_max_vote_count,
            eligibility_status: authorization_facts.eligibility_status,
        },
        last_propose_level,
        retry_count,
        proposal_weight_limit: input.proposal_weight_limit,
        total_transaction_shards: input.total_transaction_shards,
        node_transaction_shard: input.node_transaction_shard,
        shard_period_interval: input.shard_period_interval,
    }
}

fn placeholder_attempt(
    observation: &DagProposerObservation,
    input: &DagProposerSessionBeginInput,
) -> DagProposerAttemptPlan {
    DagProposerAttemptPlan {
        action: crate::dag::DAG_PROPOSER_ACTION_SKIP,
        reason_code: crate::dag::DAG_PROPOSER_REASON_MISSING_PROPOSAL_PERIOD,
        frontier: observation.frontier.frontier.clone(),
        anchor: observation.frontier.anchor,
        proposal_level: observation.frontier.propose_level,
        proposal_period_found: observation.proposal_period_found,
        proposal_period: observation.proposal_period,
        last_finalized_period: 0,
        period_block_hash_found: observation.period_block_hash_found,
        period_block_hash: observation.period_block_hash,
        vrf_input: Vec::new(),
        vote_count: 0,
        max_vote_count: 0,
        vdf_difficulty: 0,
        vdf_stale: false,
        old_proposal: false,
        update_retry_state: false,
        next_last_propose_level: 0,
        next_retry_count: 0,
        proposal_weight_limit: input.proposal_weight_limit,
        total_transaction_shards: input.total_transaction_shards,
        node_transaction_shard: input.node_transaction_shard,
        shard_period_interval: input.shard_period_interval,
    }
}

impl DagServiceState {
    /// Applies period-selected gas policy to an active proposer session.
    ///
    /// The policy is selected only after FinalChain resolves the proposal
    /// period. Updating both retained construction limits and the attempt's
    /// transaction weight keeps packing and block construction on one schedule.
    pub(crate) fn configure_proposer_gas_policy(
        &mut self,
        session_id: u64,
        proposal_weight_limit: u64,
        pbft_gas_limit: u64,
        dag_gas_limit: u64,
    ) -> Result<()> {
        let session = self
            .proposer_sessions
            .get_mut(&session_id)
            .context("DAG_PROPOSER_GAS_POLICY_SESSION_NOT_ACTIVE")?;
        ensure!(
            matches!(session.action, DagProposerSessionAction::PackTransactions),
            "DAG_PROPOSER_GAS_POLICY_WRONG_STAGE"
        );
        session.attempt.proposal_weight_limit = proposal_weight_limit;
        session.begin_input.proposal_weight_limit = proposal_weight_limit;
        session.begin_input.pbft_gas_limit = pbft_gas_limit;
        session.begin_input.dag_gas_limit = dag_gas_limit;
        Ok(())
    }

    /// Snapshots pack-shaper facts for an active proposer session.
    pub(crate) fn proposer_pack_parameters(
        &self,
        session_id: u64,
    ) -> Result<DagProposerPackParameters> {
        let session = self
            .proposer_sessions
            .get(&session_id)
            .context("DAG_PROPOSER_PACK_SESSION_NOT_ACTIVE")?;
        ensure!(
            matches!(session.action, DagProposerSessionAction::PackTransactions),
            "DAG_PROPOSER_PACK_SESSION_WRONG_STAGE"
        );
        // The verified VRF proof depends on the wallet, level and period hash.
        let seed = rustaxa_types::keccak256(&session.vrf_proof);
        Ok(DagProposerPackParameters {
            sender_rotation: u32::from_be_bytes(seed.0[..4].try_into().expect("digest prefix")),
            proposal_period: session.attempt.proposal_period,
            weight_limit: session.attempt.proposal_weight_limit,
            total_transaction_shards: session.attempt.total_transaction_shards,
            node_transaction_shard: session.attempt.node_transaction_shard,
            shard_period_interval: session.attempt.shard_period_interval,
        })
    }

    /// Applies transaction packing output and advances proposer control flow.
    pub(crate) fn apply_proposer_pack(
        &mut self,
        session_id: u64,
        network_throttled: bool,
        selected_transactions: Vec<TransactionPackingSelection>,
    ) -> Result<DagProposerSessionStep> {
        let session = self
            .proposer_sessions
            .get_mut(&session_id)
            .context("DAG_PROPOSER_PACK_SESSION_NOT_ACTIVE")?;
        ensure!(
            matches!(session.action, DagProposerSessionAction::PackTransactions),
            "DAG_PROPOSER_PACK_SESSION_WRONG_STAGE"
        );
        let post_pack = plan_dag_proposer_post_pack(DagProposerPostPackInput {
            proposal_level: session.attempt.proposal_level,
            network_throttled,
            packed_transaction_count: selected_transactions.len() as u64,
        });
        session.reason_code = post_pack.reason_code;
        session.update_retry_state = post_pack.update_retry_state;
        session.next_last_propose_level = post_pack.next_last_propose_level;
        session.next_retry_count = post_pack.next_retry_count;

        if post_pack.action != DAG_PROPOSER_ACTION_CONTINUE {
            session.action = DagProposerSessionAction::Complete;
            session.status = DAG_PROPOSER_SESSION_STATUS_COMPLETE;
            session.return_value = false;
        } else {
            session.selected_transaction_hashes = selected_transactions
                .iter()
                .map(|selected| selected.hash)
                .collect();
            session.transaction_gas_estimations = selected_transactions
                .iter()
                .map(|selected| selected.gas_used)
                .collect();
            session.vdf_message = construct_dag_vdf_message(
                session.attempt.frontier.pivot,
                &session.selected_transaction_hashes,
            );
            session.selected_transactions = selected_transactions;
            session.action = DagProposerSessionAction::StartVdf;
            session.status = DAG_PROPOSER_SESSION_STATUS_ACTIVE;
        }
        self.finish_proposer_session_step(session_id)
    }

    /// Opens a runtime-owned proposer cursor for one attempt.
    pub(crate) fn begin_proposer_session(
        &mut self,
        input: DagProposerSessionBeginInput,
        transaction_observation: DagProposerTransactionObservation,
    ) -> Result<u64> {
        let retry_key = input.wallet_vrf_public_key;
        let observation = self.proposer_observation()?;
        let attempt = placeholder_attempt(&observation, &input);
        let action = if observation.proposal_period_found {
            DagProposerSessionAction::CollectFinalChainFacts
        } else {
            DagProposerSessionAction::Complete
        };
        let status = if matches!(action, DagProposerSessionAction::Complete) {
            DAG_PROPOSER_SESSION_STATUS_COMPLETE
        } else {
            DAG_PROPOSER_SESSION_STATUS_ACTIVE
        };
        let session_id = self.next_proposer_session_id;
        self.next_proposer_session_id = self.next_proposer_session_id.saturating_add(1).max(1);
        ensure!(
            !self.proposer_sessions.contains_key(&session_id),
            "DAG_PROPOSER_SESSION_ID_COLLISION"
        );
        self.proposer_sessions.insert(
            session_id,
            DagProposerSession {
                action,
                status,
                begin_input: input,
                transaction_observation,
                observation,
                retry_key,
                reason_code: if attempt.proposal_period_found {
                    crate::dag::DAG_PROPOSER_REASON_OK
                } else {
                    crate::dag::DAG_PROPOSER_REASON_MISSING_PROPOSAL_PERIOD
                },
                return_value: false,
                update_retry_state: attempt.update_retry_state,
                next_last_propose_level: attempt.next_last_propose_level,
                next_retry_count: attempt.next_retry_count,
                record_proposed_block: false,
                minimum_vdf_difficulty: 0,
                sortition_params: empty_sortition_params(),
                vdf_message: Vec::new(),
                vrf_proof: Vec::new(),
                selected_transaction_hashes: Vec::new(),
                transaction_gas_estimations: Vec::new(),
                selected_transactions: Vec::new(),
                vdf_rlp: Vec::new(),
                unsigned_intent: None,
                signed_intent: None,
                error_code: String::new(),
                attempt,
            },
        );
        Ok(session_id)
    }

    /// Returns the current requested action for a proposer cursor.
    pub(crate) fn proposer_session_next(&mut self, session_id: u64) -> DagProposerSessionStep {
        let Some(session) = self.proposer_sessions.get(&session_id) else {
            return proposer_session_not_started_step();
        };
        let step = proposer_session_step(session);
        finish_proposer_session_step(self, session_id, step)
    }

    /// Reports add-block submission and finalizes the proposer cursor.
    pub(crate) fn report_proposer_add_block(
        &mut self,
        session_id: u64,
        report: DagProposerAddBlockReport,
    ) -> DagProposerSessionStep {
        let step = {
            let Some(session) = self.proposer_sessions.get_mut(&session_id) else {
                return proposer_session_not_started_step();
            };
            if !matches!(session.action, DagProposerSessionAction::AddBlock) {
                invalid_dag_proposer_report(
                    session,
                    "DAG_PROPOSER_SESSION_UNEXPECTED_ADD_BLOCK_REPORT",
                )
            } else if ((report.accepted || report.duplicate) && report.expired)
                || (report.accepted && !report.missing_references.is_empty())
            {
                invalid_dag_proposer_report(
                    session,
                    "DAG_PROPOSER_SESSION_INVALID_ADD_BLOCK_REPORT",
                )
            } else {
                let retry = plan_dag_proposer_retry_reset(DagProposerRetryResetInput {
                    proposal_level: session.attempt.proposal_level,
                });
                session.action = DagProposerSessionAction::Complete;
                session.status = DAG_PROPOSER_SESSION_STATUS_COMPLETE;
                session.reason_code = if report.accepted {
                    crate::dag::DAG_PROPOSER_REASON_OK
                } else if report.expired {
                    crate::dag::DAG_PROPOSER_REASON_ADD_BLOCK_EXPIRED
                } else if !report.missing_references.is_empty() {
                    crate::dag::DAG_PROPOSER_REASON_ADD_BLOCK_MISSING_REFERENCES
                } else {
                    crate::dag::DAG_PROPOSER_REASON_ADD_BLOCK_REJECTED
                };
                session.return_value = report.accepted;
                session.update_retry_state = retry.update_retry_state;
                session.next_last_propose_level = retry.next_last_propose_level;
                session.next_retry_count = retry.next_retry_count;
                session.record_proposed_block = report.accepted;
                proposer_session_step(session)
            }
        };
        finish_proposer_session_step(self, session_id, step)
    }

    /// Reads the current proposer observation with proposal-period and fingerprint.
    pub(crate) fn proposer_observation(&self) -> Result<DagProposerObservation> {
        let frontier = self.state.proposer_frontier_facts();
        let proposal_period: DagPeriodStorageLookup =
            proposal_period_for_level_from_storage(self.storage.as_ref(), frontier.propose_level)?;
        let period_block_hash = if proposal_period.found {
            let lookup =
                period_block_hash_from_storage(self.storage.as_ref(), proposal_period.period)?;
            if !lookup.found && proposal_period.period == 0 {
                DagHashStorageLookup {
                    found: true,
                    hash: H256::zero(),
                }
            } else {
                lookup
            }
        } else {
            DagHashStorageLookup {
                found: false,
                hash: H256::zero(),
            }
        };
        let fingerprint = proposer_observation_fingerprint(
            &frontier,
            proposal_period.found,
            proposal_period.period,
            period_block_hash.found,
            period_block_hash.hash,
        );
        Ok(DagProposerObservation {
            frontier,
            proposal_period_found: proposal_period.found,
            proposal_period: proposal_period.period,
            period_block_hash_found: period_block_hash.found,
            period_block_hash: period_block_hash.hash,
            fingerprint,
        })
    }

    pub(crate) fn active_proposer_pack_period(&self, session_id: u64) -> Option<u64> {
        let session = self.proposer_sessions.get(&session_id)?;
        (session.action == DagProposerSessionAction::PackTransactions)
            .then_some(session.attempt.proposal_period)
    }

    /// Returns the active proposer instruction without advancing its cursor.
    pub(crate) fn proposer_session_step(&self, session_id: u64) -> Result<DagProposerSessionStep> {
        let session = self
            .proposer_sessions
            .get(&session_id)
            .context("DAG_PROPOSER_PACK_SESSION_NOT_ACTIVE")?;
        Ok(proposer_session_step(session))
    }

    fn finish_proposer_session_step(&mut self, session_id: u64) -> Result<DagProposerSessionStep> {
        let step = self.proposer_session_step(session_id)?;
        Ok(finish_proposer_session_step(self, session_id, step))
    }

    /// Removes a proposer session without retry-state mutation.
    pub(crate) fn abort_proposer_session(&mut self, session_id: u64) -> bool {
        self.proposer_sessions.remove(&session_id).is_some()
    }
}
