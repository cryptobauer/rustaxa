//! Binds VDF and gas reports to the active verifier cursor.

use super::*;

impl DagServiceState {
    /// Takes a snapshot of the active VDF authorization cursor.
    pub(crate) fn snapshot_verify_block_vdf(
        &self,
        cursor_id: u64,
    ) -> Result<DagVerifyBlockVdfSnapshot> {
        let session = self
            .verify_block_session
            .as_ref()
            .context("DAG_VERIFY_SESSION_NOT_STARTED")?;
        ensure!(
            session.cursor_id == cursor_id,
            "DAG_VERIFY_SESSION_VDF_CURSOR_MISMATCH"
        );
        let DagVerifyBlockSessionAction::VdfSortition {
            vote_count,
            max_vote_count,
            vrf_public_key,
        } = &session.action
        else {
            anyhow::bail!("DAG_VERIFY_SESSION_UNEXPECTED_VDF_ACTION");
        };
        Ok(DagVerifyBlockVdfSnapshot {
            cursor_id: session.cursor_id,
            fingerprint: session.fingerprint,
            generation: session.generation,
            proposal_period: session.proposal_period,
            vote_count: *vote_count,
            max_vote_count: *max_vote_count,
            vrf_public_key: *vrf_public_key,
        })
    }

    /// Revalidates a VDF snapshot and applies the completion result.
    pub(crate) fn complete_verify_block_vdf(
        &mut self,
        snapshot: &DagVerifyBlockVdfSnapshot,
        vdf_status: u8,
    ) -> Result<DagVerifyBlockSessionStep> {
        {
            let session = self
                .verify_block_session
                .as_ref()
                .context("DAG_VERIFY_SESSION_NOT_STARTED")?;
            ensure!(
                session.cursor_id == snapshot.cursor_id,
                "DAG_VERIFY_SESSION_VDF_CURSOR_MISMATCH"
            );
            ensure!(
                session.fingerprint == snapshot.fingerprint,
                "DAG_VERIFY_SESSION_VDF_FINGERPRINT_MISMATCH"
            );
            ensure!(
                session.generation == snapshot.generation,
                "DAG_VERIFY_SESSION_VDF_GENERATION_MISMATCH"
            );
            let DagVerifyBlockSessionAction::VdfSortition {
                vote_count,
                max_vote_count,
                vrf_public_key,
            } = &session.action
            else {
                anyhow::bail!("DAG_VERIFY_SESSION_UNEXPECTED_VDF_ACTION");
            };
            ensure!(
                *vote_count == snapshot.vote_count
                    && *max_vote_count == snapshot.max_vote_count
                    && *vrf_public_key == snapshot.vrf_public_key,
                "DAG_VERIFY_SESSION_VDF_ACTION_MISMATCH"
            );
        };
        let Some(session) = self.verify_block_session.as_mut() else {
            return Ok(verify_block_session_not_started_step());
        };
        Ok(Self::apply_verify_block_vdf_status(session, vdf_status))
    }

    fn apply_verify_block_vdf_status(
        session: &mut DagVerifyBlockSession,
        vdf_status: u8,
    ) -> DagVerifyBlockSessionStep {
        if !matches!(
            session.action,
            DagVerifyBlockSessionAction::VdfSortition { .. }
        ) {
            return invalid_verify_block_report(
                session,
                "DAG_VERIFY_SESSION_UNEXPECTED_VDF_REPORT",
            );
        }

        let dpos_status =
            if session.eligibility_status == DAG_VERIFY_DPOS_STATUS_SNAPSHOT_UNAVAILABLE {
                DAG_VERIFY_DPOS_STATUS_SNAPSHOT_UNAVAILABLE
            } else {
                DAG_VERIFY_DPOS_STATUS_NOT_CHECKED
            };
        let vdf_decision = decide_dag_verify_vdf_dpos_authorization(DagVerifyVdfDposFacts {
            vrf_key_found: true,
            sender_eligible_vote_count: session.sender_eligible_vote_count,
            vdf_sortition_max_vote_count: session.vdf_sortition_max_vote_count,
            vdf_status,
            dpos_status,
        });
        if !vdf_decision.continue_validation {
            return complete_verify_block_session(session, vdf_decision.reject_code);
        }

        let dpos_decision = decide_dag_verify_vdf_dpos_authorization(DagVerifyVdfDposFacts {
            vrf_key_found: true,
            sender_eligible_vote_count: session.sender_eligible_vote_count,
            vdf_sortition_max_vote_count: session.vdf_sortition_max_vote_count,
            vdf_status: DAG_VERIFY_VDF_STATUS_VALID,
            dpos_status: session.eligibility_status,
        });
        if !dpos_decision.continue_validation {
            return complete_verify_block_session(session, dpos_decision.reject_code);
        }

        session.action = DagVerifyBlockSessionAction::Gas;
        session.generation = session.generation.wrapping_add(1).max(1);
        verify_block_session_step(session)
    }

    /// Reports block and tip-gas facts from public EVM estimation into the verify cursor.
    pub(crate) fn verify_block_session_report_gas(
        &mut self,
        report: DagVerifyBlockGasReport,
    ) -> Result<DagVerifyBlockSessionStep> {
        let Some(session) = self.verify_block_session.as_ref() else {
            return Ok(verify_block_session_not_started_step());
        };
        if !matches!(session.action, DagVerifyBlockSessionAction::Gas) {
            let Some(session) = self.verify_block_session.as_mut() else {
                return Ok(verify_block_session_not_started_step());
            };
            return Ok(invalid_verify_block_report(
                session,
                "DAG_VERIFY_SESSION_UNEXPECTED_GAS_REPORT",
            ));
        }

        let tips = session.tips.clone();
        let needs_tip_gas = report.dag_gas_limit == 0
            || (tips.len() as u64).saturating_add(1) > report.pbft_gas_limit / report.dag_gas_limit;
        let tip_gas_estimations = if needs_tip_gas {
            self.verify_block_session_tip_gas_estimations(&tips)?
        } else {
            Vec::new()
        };

        let result = validate_dag_verify_gas(DagVerifyGasInput {
            block_gas_estimation: report.block_gas_estimation,
            estimated_transactions_weight: report.estimated_transactions_weight,
            dag_gas_limit: report.dag_gas_limit,
            pbft_gas_limit: report.pbft_gas_limit,
            tip_gas_estimations,
        });
        let Some(session) = self.verify_block_session.as_mut() else {
            return Ok(verify_block_session_not_started_step());
        };
        Ok(complete_verify_block_session(session, result.reject_code))
    }

    fn verify_block_session_tip_gas_estimations(&self, tips: &[H256]) -> Result<Vec<DagTipGas>> {
        tips.iter()
            .map(|hash| {
                if self
                    .storage
                    .dag()
                    .by_hash_rlp_optional(*hash)
                    .context("DAG_RUNTIME_TIP_GAS_LOOKUP")?
                    .is_none()
                {
                    return Ok(DagTipGas {
                        found: false,
                        gas_estimation: 0,
                    });
                }

                let block = self
                    .storage
                    .dag()
                    .by_hash(*hash)
                    .context("DAG_RUNTIME_TIP_GAS_DECODE")?;
                Ok(DagTipGas {
                    found: true,
                    gas_estimation: block.gas_estimation,
                })
            })
            .collect()
    }
}
