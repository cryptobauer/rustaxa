//! Performs VDF verification from a captured DAG and sortition snapshot.

use super::*;

impl DagTransactionService {
    /// Runs native VDF sortition verification between cursor snapshot and revalidation.
    ///
    /// DAG and sortition guards are released before proof work. Completion
    /// advances only the exact cursor/fingerprint/generation/action snapshot.
    pub fn verify_block_vdf(
        &self,
        request: DagVerifyBlockVdfRequest,
    ) -> Result<DagVerifyBlockSessionStep> {
        let snapshot = self
            .dag
            .lock()?
            .snapshot_verify_block_vdf(request.cursor_id)?;
        ensure!(
            keccak256_bytes(&request.block_rlp) == snapshot.fingerprint,
            "DAG_VERIFY_SESSION_VDF_REQUEST_FINGERPRINT_MISMATCH"
        );
        let decoded_block = dag_manager_block_from_rlp(&request.block_rlp);
        if let Ok(block) = decoded_block.as_ref() {
            ensure!(
                block.level == request.block_level,
                "DAG_VERIFY_SESSION_VDF_REQUEST_LEVEL_MISMATCH"
            );
        }
        let sortition_params = self
            .sortition
            .lock()?
            .params_for_period_from_storage(snapshot.proposal_period)
            .context("DAG_VERIFY_SESSION_VDF_SORTITION_PARAMS")?;
        let vdf_status = match decoded_block.and_then(|_| {
            verify_dag_vdf_sortition_from_block(DagVdfSortitionBlockInput {
                block_rlp: request.block_rlp,
                block_level: request.block_level,
                proposal_period_hash: request.proposal_period_hash,
                vrf_public_key: snapshot.vrf_public_key,
                sortition_params,
                sender_eligible_vote_count: snapshot.vote_count,
                vdf_sortition_max_vote_count: snapshot.max_vote_count,
            })
        }) {
            Ok(result) => result.vdf_status,
            Err(_) => crate::dag::DAG_VERIFY_VDF_STATUS_INVALID,
        };
        self.dag
            .lock()?
            .complete_verify_block_vdf(&snapshot, vdf_status)
    }

    /// Applies retained EVM gas facts to the active native verifier cursor.
    pub fn report_verify_block_gas(
        &self,
        report: DagVerifyBlockGasReport,
    ) -> Result<DagVerifyBlockSessionStep> {
        self.dag.lock()?.verify_block_session_report_gas(report)
    }
}
