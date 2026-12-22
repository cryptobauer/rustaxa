//! Validates external FinalChain facts before proposer VRF and packing decisions.

use super::*;

fn proposer_final_chain_snapshot_matches(
    session: &DagProposerSession,
    snapshot: &DagProposerFinalChainFactsSnapshot,
) -> bool {
    matches!(
        session.action,
        DagProposerSessionAction::CollectFinalChainFacts
    ) && session.observation.fingerprint == snapshot.fingerprint
        && session.observation.proposal_period == snapshot.proposal_period
        && session.observation.proposal_period_found == snapshot.proposal_period_found
        && session.begin_input.proposer_address == snapshot.proposer_address
}

pub(super) fn revalidate_proposer_session_observation(
    state: &mut DagServiceState,
    session_id: u64,
) -> Result<Option<DagProposerSessionStep>> {
    let current = match state.proposer_observation() {
        Ok(current) => current,
        Err(error) => {
            state.proposer_sessions.remove(&session_id);
            return Err(error);
        }
    };
    if current.fingerprint == state.proposer_sessions[&session_id].observation.fingerprint {
        return Ok(None);
    }
    Ok(Some(state.cancel_stale_proposal(session_id)))
}

pub(super) fn proposer_observation_fingerprint(
    frontier: &DagProposerFrontierFacts,
    proposal_period_found: bool,
    proposal_period: u64,
    period_block_hash_found: bool,
    period_block_hash: H256,
) -> [u8; 32] {
    let mut hasher = Keccak::v256();
    hasher.update(frontier.frontier.pivot.as_bytes());
    for tip in &frontier.frontier.tips {
        hasher.update(tip.as_bytes());
    }
    hasher.update(&frontier.propose_level.to_be_bytes());
    hasher.update(frontier.anchor.as_bytes());
    hasher.update(&(frontier.non_finalized_block_count as u64).to_be_bytes());
    hasher.update(&frontier.non_finalized_min_difficulty.to_be_bytes());
    hasher.update(&[u8::from(proposal_period_found)]);
    hasher.update(&proposal_period.to_be_bytes());
    hasher.update(&[u8::from(period_block_hash_found)]);
    hasher.update(period_block_hash.as_bytes());
    let mut output = [0_u8; 32];
    hasher.finalize(&mut output);
    output
}

pub(super) fn empty_sortition_params() -> SortitionParams {
    SortitionParams {
        vrf: VrfParams { threshold_upper: 0 },
        vdf: VdfParams {
            difficulty_min: 0,
            difficulty_max: 0,
            difficulty_stale: 0,
            lambda_bound: 0,
        },
    }
}

impl DagServiceState {
    pub(crate) fn cancel_stale_proposal(&mut self, session_id: u64) -> DagProposerSessionStep {
        let session = self
            .proposer_sessions
            .get_mut(&session_id)
            .expect("session still live");
        session.action = DagProposerSessionAction::Complete;
        session.status = DAG_PROPOSER_SESSION_STATUS_COMPLETE;
        session.reason_code = crate::dag::DAG_PROPOSER_REASON_STALE_OBSERVATION;
        session.return_value = false;
        session.update_retry_state = false;
        session.error_code = "DAG_PROPOSER_SESSION_STALE_OBSERVATION".to_owned();
        let step = proposer_session_step(session);
        finish_proposer_session_step(self, session_id, step)
    }

    /// Validates and snapshots a proposer cursor before external chain/sortition facts.
    pub(crate) fn prepare_proposer_final_chain_facts(
        &mut self,
        session_id: u64,
    ) -> DagProposerFinalChainFactsPreparation {
        let Some(session) = self.proposer_sessions.get(&session_id) else {
            return DagProposerFinalChainFactsPreparation::Step(
                proposer_session_not_started_step_boxed(),
            );
        };
        if !matches!(
            session.action,
            DagProposerSessionAction::CollectFinalChainFacts
        ) {
            let session = self
                .proposer_sessions
                .get_mut(&session_id)
                .expect("session still exists");
            let step = invalid_dag_proposer_report(
                session,
                "DAG_PROPOSER_SESSION_UNEXPECTED_FINAL_CHAIN_FACTS_REPORT",
            );
            return DagProposerFinalChainFactsPreparation::Step(Box::new(
                finish_proposer_session_step(self, session_id, step),
            ));
        }
        DagProposerFinalChainFactsPreparation::Snapshot(DagProposerFinalChainFactsSnapshot {
            session_id,
            fingerprint: session.observation.fingerprint,
            proposal_period: session.observation.proposal_period,
            proposer_address: session.begin_input.proposer_address,
            proposal_period_found: session.observation.proposal_period_found,
        })
    }

    /// Removes only the exact proposer cursor that owned a failed composed lookup.
    pub(crate) fn cleanup_proposer_final_chain_facts(
        &mut self,
        snapshot: &DagProposerFinalChainFactsSnapshot,
    ) -> bool {
        if self
            .proposer_sessions
            .get(&snapshot.session_id)
            .is_some_and(|session| proposer_final_chain_snapshot_matches(session, snapshot))
        {
            self.proposer_sessions.remove(&snapshot.session_id);
            return true;
        }
        false
    }

    /// Revalidates and applies FinalChain/sortition facts into one proposer cursor.
    pub(crate) fn apply_proposer_final_chain_facts(
        &mut self,
        snapshot: &DagProposerFinalChainFactsSnapshot,
        last_finalized_period: u64,
        authorization_facts: DagDposAuthorizationFacts,
        sortition_params: SortitionParams,
        initially_loaded_params: SortitionParams,
    ) -> Result<DagProposerSessionStep> {
        let Some(session) = self.proposer_sessions.get(&snapshot.session_id) else {
            anyhow::bail!("DAG_PROPOSER_SESSION_STALE_CURSOR");
        };
        ensure!(
            matches!(
                session.action,
                DagProposerSessionAction::CollectFinalChainFacts
            ),
            "DAG_PROPOSER_SESSION_STALE_ACTION"
        );
        ensure!(
            session.observation.fingerprint == snapshot.fingerprint,
            "DAG_PROPOSER_SESSION_STALE_FINGERPRINT"
        );
        ensure!(
            session.observation.proposal_period == snapshot.proposal_period,
            "DAG_PROPOSER_SESSION_STALE_PROPOSAL_PERIOD"
        );
        ensure!(
            session.observation.proposal_period_found == snapshot.proposal_period_found,
            "DAG_PROPOSER_SESSION_STALE_PROPOSAL_PERIOD_FOUND"
        );
        ensure!(
            session.begin_input.proposer_address == snapshot.proposer_address,
            "DAG_PROPOSER_SESSION_STALE_PROPOSER_ADDRESS"
        );
        ensure!(
            sortition_params == initially_loaded_params,
            "DAG_PROPOSER_SESSION_SORTITION_PARAMS_STALE_RETRY"
        );

        let current = match self.proposer_observation() {
            Ok(current) => current,
            Err(error) => {
                self.proposer_sessions.remove(&snapshot.session_id);
                return Err(error);
            }
        };
        if current.fingerprint != snapshot.fingerprint {
            let session = self
                .proposer_sessions
                .get_mut(&snapshot.session_id)
                .expect("snapshot still live");
            session.action = DagProposerSessionAction::Complete;
            session.status = DAG_PROPOSER_SESSION_STATUS_COMPLETE;
            session.reason_code = crate::dag::DAG_PROPOSER_REASON_STALE_OBSERVATION;
            session.error_code = "DAG_PROPOSER_SESSION_STALE_OBSERVATION".to_owned();
            let step = proposer_session_step(session);
            return Ok(finish_proposer_session_step(
                self,
                snapshot.session_id,
                step,
            ));
        }

        let session = &self.proposer_sessions[&snapshot.session_id];
        let retry = self.proposer_retry_states.get(&session.retry_key);
        let last_propose_level = retry.map_or(0, |state| state.last_propose_level);
        let retry_count = retry.map_or(0, |state| state.retry_count);
        let attempt_input = domain_attempt_preparation_input(
            &session.begin_input,
            session.transaction_observation,
            &session.observation,
            last_finalized_period,
            authorization_facts,
            last_propose_level,
            retry_count,
        );
        let minimum_vdf_difficulty = sortition_params.vdf.difficulty_min;
        let attempt = match prepare_dag_proposer_attempt(attempt_input) {
            Ok(attempt) => attempt,
            Err(error) => {
                self.proposer_sessions.remove(&snapshot.session_id);
                return Err(error);
            }
        };
        let action = if attempt.action == DAG_PROPOSER_ACTION_CONTINUE {
            DagProposerSessionAction::ProveVrf
        } else {
            DagProposerSessionAction::Complete
        };
        let session = self
            .proposer_sessions
            .get_mut(&snapshot.session_id)
            .expect("snapshot still live");
        self.proposer_retry_states
            .entry(session.retry_key)
            .or_insert(DagProposerRetryState {
                last_propose_level,
                retry_count,
                max_retry_count: session.begin_input.max_retry_count,
            })
            .max_retry_count = session.begin_input.max_retry_count;
        session.status = if matches!(action, DagProposerSessionAction::Complete) {
            DAG_PROPOSER_SESSION_STATUS_COMPLETE
        } else {
            DAG_PROPOSER_SESSION_STATUS_ACTIVE
        };
        session.action = action;
        session.reason_code = attempt.reason_code;
        session.update_retry_state = attempt.update_retry_state;
        session.next_last_propose_level = attempt.next_last_propose_level;
        session.next_retry_count = attempt.next_retry_count;
        session.minimum_vdf_difficulty = minimum_vdf_difficulty;
        session.sortition_params = sortition_params;
        session.attempt = attempt;
        let step = proposer_session_step(session);
        Ok(finish_proposer_session_step(
            self,
            snapshot.session_id,
            step,
        ))
    }

    /// Verifies one host-key-custody VRF report and completes proposer gating.
    ///
    /// The proof is checked against the cursor's public key and exact VRF
    /// message. Invalid shape/proofs remove only this cursor and return an
    /// error; stale/wrong-stage reports preserve the cursor as an invalid-report
    /// step. No secret key enters native configuration or state.
    pub(crate) fn report_proposer_vrf(
        &mut self,
        session_id: u64,
        report: DagProposerVrfReport,
    ) -> Result<DagProposerSessionStep> {
        let Some(session) = self.proposer_sessions.get(&session_id) else {
            return Ok(proposer_session_not_started_step());
        };
        if !matches!(session.action, DagProposerSessionAction::ProveVrf) {
            let session = self
                .proposer_sessions
                .get_mut(&session_id)
                .expect("session remains live");
            return Ok(invalid_dag_proposer_report(
                session,
                "DAG_PROPOSER_SESSION_UNEXPECTED_VRF_REPORT",
            ));
        }
        let proof: [u8; 80] = match report.proof.as_slice().try_into() {
            Ok(proof) => proof,
            Err(_) => {
                self.proposer_sessions.remove(&session_id);
                return Err(anyhow!("DAG_PROPOSER_VRF_PROOF_LENGTH_INVALID"));
            }
        };
        let reported_output: [u8; 64] = match report.output.as_slice().try_into() {
            Ok(output) => output,
            Err(_) => {
                self.proposer_sessions.remove(&session_id);
                return Err(anyhow!("DAG_PROPOSER_VRF_OUTPUT_LENGTH_INVALID"));
            }
        };
        let verified_output = vrf::verify_output(
            &session.begin_input.wallet_vrf_public_key,
            &proof,
            &session.attempt.vrf_input,
        )?
        .ok_or_else(|| anyhow!("DAG_PROPOSER_VRF_PROOF_INVALID"))?;
        ensure!(
            verified_output == reported_output,
            "DAG_PROPOSER_VRF_OUTPUT_MISMATCH"
        );
        let attempt = complete_dag_proposer_attempt_vrf(DagProposerAttemptVrfCompletionInput {
            prepared: session.attempt.clone(),
            frontier: session.observation.frontier.clone(),
            vrf_output: verified_output,
            sortition_params: session.sortition_params,
            max_non_finalized_dag_blocks: session.begin_input.max_non_finalized_dag_blocks,
            max_non_finalized_dag_blocks_low_difficulty: session
                .begin_input
                .max_non_finalized_dag_blocks_low_difficulty,
            last_propose_level: session.attempt.next_last_propose_level,
            retry_count: session.attempt.next_retry_count,
            max_retry_count: session.begin_input.max_retry_count,
        })?;
        let session = self
            .proposer_sessions
            .get_mut(&session_id)
            .expect("session remains live");
        session.status = if attempt.action == DAG_PROPOSER_ACTION_CONTINUE {
            DAG_PROPOSER_SESSION_STATUS_ACTIVE
        } else {
            DAG_PROPOSER_SESSION_STATUS_COMPLETE
        };
        session.action = if attempt.action == DAG_PROPOSER_ACTION_CONTINUE {
            DagProposerSessionAction::PackTransactions
        } else {
            DagProposerSessionAction::Complete
        };
        session.reason_code = attempt.reason_code;
        session.update_retry_state = attempt.update_retry_state;
        session.next_last_propose_level = attempt.next_last_propose_level;
        session.next_retry_count = attempt.next_retry_count;
        session.vrf_proof = proof.to_vec();
        session.attempt = attempt;
        let step = proposer_session_step(session);
        Ok(finish_proposer_session_step(self, session_id, step))
    }
}
