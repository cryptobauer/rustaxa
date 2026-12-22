//! Sequences the VDF, signing, and stale-proof steps.

use super::*;
use crate::dag::DagProposerBlockConstructionPlan;

mod sibling;

fn construct_block(
    state: &DagServiceState,
    session: &DagProposerSession,
) -> Result<DagProposerBlockConstructionPlan> {
    let input = &session.begin_input;
    plan_dag_proposer_block_construction_from_storage(
        state.storage.as_ref(),
        DagProposerStorageBlockConstructionInput {
            frontier_tips: session.observation.frontier.frontier.tips.clone(),
            transaction_gas_estimations: session.transaction_gas_estimations.clone(),
            pbft_gas_limit: input.pbft_gas_limit,
            dag_gas_limit: input.dag_gas_limit,
            max_tips: input.max_tips,
        },
    )
}

fn prepare_proposer_session_signing(
    state: &mut DagServiceState,
    session_id: u64,
    vdf_rlp: Vec<u8>,
) -> Result<DagProposerSessionStep> {
    let construction = construct_block(state, &state.proposer_sessions[&session_id]);
    prepare_signing(state, session_id, vdf_rlp, construction)
}

fn prepare_signing(
    state: &mut DagServiceState,
    session_id: u64,
    vdf_rlp: Vec<u8>,
    construction: Result<DagProposerBlockConstructionPlan>,
) -> Result<DagProposerSessionStep> {
    let session = &state.proposer_sessions[&session_id];
    let pivot = session.observation.frontier.frontier.pivot;
    let proposal_level = session.attempt.proposal_level;
    let transaction_hashes = session.selected_transaction_hashes.clone();

    let prepared = (|| -> Result<DagProposerUnsignedBlockIntent> {
        let construction = construction?;
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .context("DAG_PROPOSER_CURRENT_TIMESTAMP")?
            .as_secs();
        Ok(plan_dag_proposer_block_intent(
            DagProposerBlockIntentInput {
                pivot,
                level: proposal_level,
                timestamp,
                vdf_rlp,
                selected_tips: construction.selected_tips,
                transaction_hashes,
                block_gas_estimation: construction.block_gas_estimation,
            },
        ))
    })();
    let intent = match prepared {
        Ok(intent) => intent,
        Err(error) => {
            state.proposer_sessions.remove(&session_id);
            return Err(error);
        }
    };
    let session = state
        .proposer_sessions
        .get_mut(&session_id)
        .expect("session still live");
    session.vdf_rlp = intent.vdf_rlp.clone();
    session.unsigned_intent = Some(intent);
    session.action = DagProposerSessionAction::SignBlock;
    Ok(proposer_session_step(session))
}

impl DagServiceState {
    /// Polls proposer VDF work and triggers cancellation when the frontier advanced.
    pub(crate) fn proposer_session_poll_vdf(&mut self, session_id: u64) -> DagProposerSessionStep {
        let latest_proposal_level = self.state.proposer_frontier_facts().propose_level;
        let step = {
            let Some(session) = self.proposer_sessions.get_mut(&session_id) else {
                return proposer_session_not_started_step();
            };
            if !matches!(session.action, DagProposerSessionAction::StartVdf) {
                invalid_dag_proposer_report(
                    session,
                    "DAG_PROPOSER_SESSION_UNEXPECTED_VDF_WAIT_REPORT",
                )
            } else {
                let wait = plan_dag_proposer_vdf_wait(DagProposerVdfWaitInput {
                    proposal_level: session.attempt.proposal_level,
                    latest_proposal_level,
                    vdf_difficulty: session.attempt.vdf_difficulty,
                    minimum_vdf_difficulty: session.minimum_vdf_difficulty,
                });
                if !wait.cancel_in_flight_proof {
                    proposer_session_step(session)
                } else {
                    let retry = plan_dag_proposer_retry_reset(DagProposerRetryResetInput {
                        proposal_level: session.attempt.proposal_level,
                    });
                    let mut step = proposer_session_step(session);
                    session.action = DagProposerSessionAction::CancelVdf;
                    session.status = DAG_PROPOSER_SESSION_STATUS_COMPLETE;
                    step.action = DagProposerSessionAction::CancelVdf;
                    step.status = DAG_PROPOSER_SESSION_STATUS_COMPLETE;
                    step.return_value = true;
                    step.update_retry_state = retry.update_retry_state;
                    step.next_last_propose_level = retry.next_last_propose_level;
                    step.next_retry_count = retry.next_retry_count;
                    step
                }
            }
        };
        finish_proposer_session_step(self, session_id, step)
    }

    /// Applies VDF proof completion to a proposer cursor.
    pub(crate) fn report_proposer_vdf_proof(
        &mut self,
        session_id: u64,
        report: DagProposerVdfProofReport,
    ) -> Result<DagProposerSessionStep> {
        let Some(session) = self.proposer_sessions.get_mut(&session_id) else {
            return Ok(proposer_session_not_started_step());
        };
        if !matches!(session.action, DagProposerSessionAction::StartVdf) {
            let step = invalid_dag_proposer_report(
                session,
                "DAG_PROPOSER_SESSION_UNEXPECTED_VDF_PROOF_REPORT",
            );
            return Ok(finish_proposer_session_step(self, session_id, step));
        }
        if !report.proof_ok {
            let step =
                invalid_dag_proposer_report(session, "DAG_PROPOSER_SESSION_VDF_PROOF_FAILED");
            return Ok(finish_proposer_session_step(self, session_id, step));
        }
        if let Some(step) = revalidate_proposer_session_observation(self, session_id)? {
            return Ok(step);
        }
        if self
            .proposer_sessions
            .get(&session_id)
            .expect("session still live")
            .attempt
            .vdf_stale
        {
            let session = self
                .proposer_sessions
                .get_mut(&session_id)
                .expect("session still live");
            session.vdf_rlp = report.vdf_rlp;
            session.action = DagProposerSessionAction::StaleProofSleep;
            return Ok(proposer_session_step(session));
        }
        prepare_proposer_session_signing(self, session_id, report.vdf_rlp)
    }

    /// Resumes a stale-proof cursor after compatibility sleep.
    pub(crate) fn resume_proposer_stale_proof(
        &mut self,
        session_id: u64,
    ) -> Result<DagProposerSessionStep> {
        let latest_proposal_level = self.state.proposer_frontier_facts().propose_level;
        let Some(session) = self.proposer_sessions.get_mut(&session_id) else {
            return Ok(proposer_session_not_started_step());
        };
        if !matches!(session.action, DagProposerSessionAction::StaleProofSleep) {
            let step = invalid_dag_proposer_report(
                session,
                "DAG_PROPOSER_SESSION_UNEXPECTED_STALE_PROOF_REPORT",
            );
            return Ok(finish_proposer_session_step(self, session_id, step));
        }
        if let Some(step) = revalidate_proposer_session_observation(self, session_id)? {
            return Ok(step);
        }
        let session = self
            .proposer_sessions
            .get_mut(&session_id)
            .expect("session still live");
        let stale = plan_dag_proposer_stale_proof(DagProposerStaleProofInput {
            proposal_level: session.attempt.proposal_level,
            latest_proposal_level,
        });
        session.reason_code = stale.reason_code;
        session.update_retry_state = stale.update_retry_state;
        session.next_last_propose_level = stale.next_last_propose_level;
        session.next_retry_count = stale.next_retry_count;
        if stale.action != DAG_PROPOSER_ACTION_CONTINUE {
            session.action = DagProposerSessionAction::Complete;
            session.status = DAG_PROPOSER_SESSION_STATUS_COMPLETE;
            session.return_value = false;
            let step = proposer_session_step(session);
            return Ok(finish_proposer_session_step(self, session_id, step));
        }
        let vdf_rlp = session.vdf_rlp.clone();
        prepare_proposer_session_signing(self, session_id, vdf_rlp)
    }

    /// Reports one recovered signature and advances to add-block.
    pub(crate) fn report_proposer_signing(
        &mut self,
        session_id: u64,
        report: DagProposerSigningReport,
    ) -> Result<DagProposerSessionStep> {
        let Some(session) = self.proposer_sessions.get_mut(&session_id) else {
            return Ok(proposer_session_not_started_step());
        };
        if !matches!(session.action, DagProposerSessionAction::SignBlock) {
            let step = invalid_dag_proposer_report(
                session,
                "DAG_PROPOSER_SESSION_UNEXPECTED_SIGNING_REPORT",
            );
            return Ok(finish_proposer_session_step(self, session_id, step));
        }
        let intent = session
            .unsigned_intent
            .clone()
            .context("DAG_PROPOSER_SIGNING_INTENT_MISSING")?;
        let proposer_address = session.begin_input.proposer_address;
        if report.signature.len() != 65 {
            self.proposer_sessions.remove(&session_id);
            anyhow::bail!("DAG_PROPOSER_SIGNATURE_INVALID_LENGTH");
        }
        let signed = match (|| -> Result<DagProposerSignedBlockIntent> {
            let signed =
                finalize_dag_proposer_signed_block_intent(DagProposerSignedBlockIntentInput {
                    intent,
                    signature: report.signature,
                })?;
            let block = DagBlock::try_from(DagBlockRlp::new(&signed.block_rlp))
                .context("DAG_PROPOSER_SIGNED_BLOCK_DECODE")?;
            let recovered = block
                .recover_sender()
                .context("DAG_PROPOSER_SIGNATURE_RECOVERY")?;
            ensure!(
                recovered.0 == proposer_address,
                "DAG_PROPOSER_SIGNATURE_PROPOSER_MISMATCH"
            );
            Ok(signed)
        })() {
            Ok(signed) => signed,
            Err(error) => {
                self.proposer_sessions.remove(&session_id);
                return Err(error);
            }
        };
        let session = self
            .proposer_sessions
            .get_mut(&session_id)
            .expect("session still live");
        session.signed_intent = Some(signed);
        session.action = DagProposerSessionAction::AddBlock;
        Ok(proposer_session_step(session))
    }
}
