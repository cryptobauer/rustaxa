//! Checks transaction resolution and DPoS facts for the active DAG verification session.

use super::*;

pub(super) fn verify_block_session_step(
    session: &DagVerifyBlockSession,
) -> DagVerifyBlockSessionStep {
    match &session.action {
        DagVerifyBlockSessionAction::TransactionQuery(_) => DagVerifyBlockSessionStep {
            cursor_id: session.cursor_id,
            status: DAG_VERIFY_SESSION_STATUS_ACTIVE,
            action: DAG_VERIFY_SESSION_ACTION_TRANSACTION_QUERY,
            complete: false,
            reject_code: session.reject_code,
            proposal_period: session.proposal_period,
            vote_count: 0,
            max_vote_count: 0,
            error_code: session.error_code.clone(),
        },
        DagVerifyBlockSessionAction::AuthorizationFacts => DagVerifyBlockSessionStep {
            cursor_id: session.cursor_id,
            status: DAG_VERIFY_SESSION_STATUS_ACTIVE,
            action: DAG_VERIFY_SESSION_ACTION_AUTHORIZATION_FACTS,
            complete: false,
            reject_code: session.reject_code,
            proposal_period: session.proposal_period,
            vote_count: 0,
            max_vote_count: 0,
            error_code: session.error_code.clone(),
        },
        DagVerifyBlockSessionAction::VdfSortition {
            vote_count,
            max_vote_count,
            ..
        } => DagVerifyBlockSessionStep {
            cursor_id: session.cursor_id,
            status: DAG_VERIFY_SESSION_STATUS_ACTIVE,
            action: DAG_VERIFY_SESSION_ACTION_VDF_SORTITION,
            complete: false,
            reject_code: session.reject_code,
            proposal_period: session.proposal_period,
            vote_count: *vote_count,
            max_vote_count: *max_vote_count,
            error_code: session.error_code.clone(),
        },
        DagVerifyBlockSessionAction::Gas => DagVerifyBlockSessionStep {
            cursor_id: session.cursor_id,
            status: DAG_VERIFY_SESSION_STATUS_ACTIVE,
            action: DAG_VERIFY_SESSION_ACTION_GAS,
            complete: false,
            reject_code: session.reject_code,
            proposal_period: session.proposal_period,
            vote_count: 0,
            max_vote_count: 0,
            error_code: session.error_code.clone(),
        },
        DagVerifyBlockSessionAction::Complete => DagVerifyBlockSessionStep {
            cursor_id: session.cursor_id,
            status: DAG_VERIFY_SESSION_STATUS_COMPLETE,
            action: DAG_VERIFY_SESSION_ACTION_NONE,
            complete: true,
            reject_code: session.reject_code,
            proposal_period: session.proposal_period,
            vote_count: 0,
            max_vote_count: 0,
            error_code: session.error_code.clone(),
        },
    }
}

pub(super) fn invalid_verify_block_report(
    session: &mut DagVerifyBlockSession,
    error_code: &str,
) -> DagVerifyBlockSessionStep {
    session.action = DagVerifyBlockSessionAction::Complete;
    session.generation = session.generation.wrapping_add(1).max(1);
    session.error_code = error_code.to_string();
    DagVerifyBlockSessionStep {
        cursor_id: session.cursor_id,
        status: DAG_VERIFY_SESSION_STATUS_INVALID_REPORT,
        action: DAG_VERIFY_SESSION_ACTION_NONE,
        complete: true,
        reject_code: session.reject_code,
        proposal_period: session.proposal_period,
        vote_count: 0,
        max_vote_count: 0,
        error_code: session.error_code.clone(),
    }
}

pub(super) fn complete_verify_block_session(
    session: &mut DagVerifyBlockSession,
    reject_code: u32,
) -> DagVerifyBlockSessionStep {
    session.reject_code = reject_code;
    session.action = DagVerifyBlockSessionAction::Complete;
    session.generation = session.generation.wrapping_add(1).max(1);
    verify_block_session_step(session)
}

pub(super) fn verify_block_session_not_started_step() -> DagVerifyBlockSessionStep {
    DagVerifyBlockSessionStep {
        cursor_id: 0,
        status: DAG_VERIFY_SESSION_STATUS_INVALID_REPORT,
        action: DAG_VERIFY_SESSION_ACTION_NONE,
        complete: true,
        reject_code: 0,
        proposal_period: 0,
        vote_count: 0,
        max_vote_count: 0,
        error_code: "DAG_VERIFY_SESSION_NOT_STARTED".to_string(),
    }
}

fn verify_block_authorization_snapshot_matches(
    session: &DagVerifyBlockSession,
    snapshot: &DagVerifyBlockAuthorizationSnapshot,
) -> bool {
    session.cursor_id == snapshot.cursor_id
        && session.fingerprint == snapshot.fingerprint
        && session.generation == snapshot.generation
        && session.proposal_period == snapshot.proposal_period
        && session.block_rlp == snapshot.block_rlp
        && matches!(
            session.action,
            DagVerifyBlockSessionAction::AuthorizationFacts
        )
}

impl DagServiceState {
    /// Start a verification cursor for the supplied block and check its stored references.
    pub(crate) fn begin_verify_block_session(
        &mut self,
        input: DagVerifyBlockSessionInput,
    ) -> Result<()> {
        let fingerprint = input.block_hash;
        let cursor_id = self.next_verify_block_session_id;
        self.next_verify_block_session_id =
            self.next_verify_block_session_id.wrapping_add(1).max(1);
        let tips = input.tips.clone();
        let precheck = verify_precheck_from_storage(
            self.storage.as_ref(),
            DagVerifyPrecheckStorageInput {
                block_level: input.block_level,
                pivot: H256::from(input.pivot),
                tips: tips.clone(),
                dag_expiry_level: self.state.dag_expiry_level(),
            },
        )
        .context("DAG_RUNTIME_VERIFY_SESSION_PRECHECK")?;

        let expected_transactions = input.block_transaction_hashes.len() as u64;
        let action = if precheck.continue_validation {
            let block_transaction_hashes = input.block_transaction_hashes.clone();
            let supplied_transaction_hashes = input.supplied_transaction_hashes.clone();
            let query_plan = plan_dag_verify_transaction_query(
                &block_transaction_hashes,
                &supplied_transaction_hashes,
            );
            DagVerifyBlockSessionAction::TransactionQuery(query_plan.query_hashes)
        } else {
            DagVerifyBlockSessionAction::Complete
        };

        self.verify_block_session = Some(DagVerifyBlockSession {
            cursor_id,
            fingerprint,
            generation: 1,
            action,
            tips,
            proposal_period: precheck.proposal_period,
            block_rlp: input.block_rlp,
            expected_transactions,
            reject_code: precheck.reject_code,
            sender_eligible_vote_count: 0,
            vdf_sortition_max_vote_count: 0,
            eligibility_status: DAG_VERIFY_DPOS_STATUS_NOT_CHECKED,
            error_code: String::new(),
        });
        Ok(())
    }

    /// Returns the current requested action for the verification cursor.
    pub(crate) fn verify_block_session_next(&self) -> DagVerifyBlockSessionStep {
        let Some(session) = self.verify_block_session.as_ref() else {
            return verify_block_session_not_started_step();
        };
        verify_block_session_step(session)
    }

    /// Applies resolved transaction availability and advances authorization planning.
    pub(crate) fn verify_block_session_apply_transaction_resolution(
        &mut self,
        resolved_transactions: u64,
    ) -> DagVerifyBlockSessionStep {
        let Some(session) = self.verify_block_session.as_mut() else {
            return verify_block_session_not_started_step();
        };
        if !matches!(
            session.action,
            DagVerifyBlockSessionAction::TransactionQuery(_)
        ) {
            return invalid_verify_block_report(
                session,
                "DAG_VERIFY_SESSION_UNEXPECTED_TRANSACTION_REPORT",
            );
        }

        let availability =
            validate_dag_verify_transaction_availability(DagVerifyTransactionAvailabilityInput {
                expected_transactions: session.expected_transactions,
                resolved_transactions,
            });
        if !availability.continue_validation {
            return complete_verify_block_session(session, availability.reject_code);
        }

        session.action = DagVerifyBlockSessionAction::AuthorizationFacts;
        session.generation = session.generation.wrapping_add(1).max(1);
        verify_block_session_step(session)
    }

    /// Returns the active transaction query without advancing its cursor.
    pub(crate) fn verify_block_transaction_query(&self) -> Result<DagVerifyBlockTransactionQuery> {
        let Some(session) = self.verify_block_session.as_ref() else {
            anyhow::bail!("DAG_VERIFY_SESSION_NOT_STARTED");
        };
        let DagVerifyBlockSessionAction::TransactionQuery(hashes) = &session.action else {
            anyhow::bail!("DAG_VERIFY_SESSION_UNEXPECTED_TRANSACTION_COMPLETION");
        };
        Ok(DagVerifyBlockTransactionQuery {
            cursor_id: session.cursor_id,
            proposal_period: session.proposal_period,
            hashes: hashes.clone(),
            expected_transactions: session.expected_transactions,
        })
    }

    /// Revalidates that a transaction completion still targets the active cursor.
    pub(crate) fn verify_block_session_validate_transaction_completion(
        &self,
        cursor_id: u64,
        proposal_period: u64,
    ) -> Result<DagVerifyBlockTransactionQuery> {
        let query = self.verify_block_transaction_query()?;
        ensure!(
            query.cursor_id == cursor_id,
            "DAG_VERIFY_SESSION_TRANSACTION_CURSOR_MISMATCH"
        );
        ensure!(
            query.proposal_period == proposal_period,
            "DAG_VERIFY_SESSION_TRANSACTION_PERIOD_MISMATCH"
        );
        Ok(query)
    }

    /// Snapshots authorization facts for the exact active verify cursor.
    pub(crate) fn prepare_verify_block_authorization(
        &mut self,
    ) -> DagVerifyBlockAuthorizationPreparation {
        let Some(session) = self.verify_block_session.as_mut() else {
            return DagVerifyBlockAuthorizationPreparation::Step(
                verify_block_session_not_started_step(),
            );
        };
        if !matches!(
            session.action,
            DagVerifyBlockSessionAction::AuthorizationFacts
        ) {
            return DagVerifyBlockAuthorizationPreparation::Step(invalid_verify_block_report(
                session,
                "DAG_VERIFY_SESSION_UNEXPECTED_AUTHORIZATION_REPORT",
            ));
        }

        DagVerifyBlockAuthorizationPreparation::Snapshot(DagVerifyBlockAuthorizationSnapshot {
            cursor_id: session.cursor_id,
            fingerprint: session.fingerprint,
            generation: session.generation,
            proposal_period: session.proposal_period,
            block_rlp: session.block_rlp.clone(),
        })
    }

    /// Removes only the exact authorization cursor that requested facts.
    pub(crate) fn cleanup_verify_block_authorization(
        &mut self,
        snapshot: &DagVerifyBlockAuthorizationSnapshot,
    ) -> bool {
        let matches = self
            .verify_block_session
            .as_ref()
            .is_some_and(|session| verify_block_authorization_snapshot_matches(session, snapshot));
        if matches {
            self.verify_block_session = None;
        }
        matches
    }

    /// Revalidates and applies FinalChain DPoS authorization facts.
    pub(crate) fn apply_verify_block_authorization(
        &mut self,
        snapshot: &DagVerifyBlockAuthorizationSnapshot,
        facts: DagDposAuthorizationFacts,
    ) -> Result<DagVerifyBlockSessionStep> {
        let session = self
            .verify_block_session
            .as_mut()
            .context("DAG_VERIFY_SESSION_NOT_STARTED")?;
        ensure!(
            verify_block_authorization_snapshot_matches(session, snapshot),
            "DAG_VERIFY_SESSION_AUTHORIZATION_CURSOR_MISMATCH"
        );

        session.sender_eligible_vote_count = facts.sender_eligible_vote_count;
        session.vdf_sortition_max_vote_count = facts.vdf_sortition_max_vote_count;
        session.eligibility_status = facts.eligibility_status;

        let dpos_status = if facts.eligibility_status == DAG_VERIFY_DPOS_STATUS_SNAPSHOT_UNAVAILABLE
        {
            DAG_VERIFY_DPOS_STATUS_SNAPSHOT_UNAVAILABLE
        } else {
            DAG_VERIFY_DPOS_STATUS_NOT_CHECKED
        };
        let decision = decide_dag_verify_vdf_dpos_authorization(DagVerifyVdfDposFacts {
            vrf_key_found: facts.vrf_key_found && facts.vrf_key.is_some(),
            sender_eligible_vote_count: facts.sender_eligible_vote_count,
            vdf_sortition_max_vote_count: facts.vdf_sortition_max_vote_count,
            vdf_status: DAG_VERIFY_VDF_STATUS_NOT_CHECKED,
            dpos_status,
        });
        if !decision.continue_validation {
            return Ok(complete_verify_block_session(session, decision.reject_code));
        }

        session.action = DagVerifyBlockSessionAction::VdfSortition {
            vote_count: decision.vote_count,
            max_vote_count: decision.max_vote_count,
            vrf_public_key: facts
                .vrf_key
                .context("DAG_VERIFY_SESSION_AUTHORIZATION_VRF_KEY_MISSING")?,
        };
        session.generation = session.generation.wrapping_add(1).max(1);
        Ok(verify_block_session_step(session))
    }
}
