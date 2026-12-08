//! Performs VDF verification from a captured DAG and sortition snapshot.

use super::*;

mod cache;
use crate::dag::{DAG_VERIFY_VDF_STATUS_INVALID, DAG_VERIFY_VDF_STATUS_VALID};
pub(super) use cache::ProofCache;
use cache::ProofInputs;

#[cfg(test)]
mod tests;

impl DagTransactionService {
    /// Runs native VDF sortition verification between cursor snapshot and revalidation.
    ///
    /// DAG and sortition guards are released before proof work. Completion
    /// advances only the exact cursor/fingerprint/generation/action snapshot.
    pub fn verify_block_vdf(
        &self,
        request: DagVerifyBlockVdfRequest,
    ) -> Result<DagVerifyBlockSessionStep> {
        self.verify_block_vdf_observed(request, |_| {}, None)
    }

    pub(crate) fn verify_block_vdf_observed(
        &self,
        request: DagVerifyBlockVdfRequest,
        observe_cache: impl FnOnce(bool),
        observe_verification: Option<rustaxa_vdf::sortition::SortitionVerificationObserver<'_>>,
    ) -> Result<DagVerifyBlockSessionStep> {
        let snapshot = self
            .dag
            .lock()?
            .snapshot_verify_block_vdf(request.cursor_id)?;
        ensure!(
            keccak256_bytes(&request.block_rlp) == snapshot.fingerprint,
            "DAG_VERIFY_SESSION_VDF_REQUEST_FINGERPRINT_MISMATCH"
        );
        let decoded_block =
            DagBlock::try_from(DagBlockRlp::new(&request.block_rlp)).and_then(|block| {
                let payload = rustaxa_vdf::sortition::decode_legacy_vdf_sortition(&block.vdf)?;
                Ok((block, payload))
            });
        if let Ok((block, _)) = decoded_block.as_ref() {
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
        let (vdf_status, verified_inputs) = if let Ok((block, payload)) = decoded_block {
            let inputs = ProofInputs {
                block_level: request.block_level,
                proposal_period: snapshot.proposal_period,
                proposal_period_hash: request.proposal_period_hash,
                sortition_params,
                vote_count: snapshot.vote_count,
                max_vote_count: snapshot.max_vote_count,
                vrf_public_key: snapshot.vrf_public_key,
            };
            let reused =
                self.vdf_proofs
                    .contains(snapshot.fingerprint, &request.block_rlp, &inputs);
            if reused {
                observe_cache(true);
                #[cfg(test)]
                benchmark_dag_proof::record_hit();
                (DAG_VERIFY_VDF_STATUS_VALID, None)
            } else {
                let verify = || {
                    verify_decoded_block_sortition(
                        &block,
                        &payload,
                        inputs.proposal_period_hash,
                        &inputs.vrf_public_key,
                        inputs.sortition_params,
                        inputs.vote_count,
                        inputs.max_vote_count,
                        observe_verification,
                    )
                };
                #[cfg(test)]
                let result = benchmark_dag_proof::measure_proof(verify);
                #[cfg(not(test))]
                let result = verify();
                observe_cache(false);
                let status = result.map_or(DAG_VERIFY_VDF_STATUS_INVALID, |proof| proof.vdf_status);
                (
                    status,
                    (status == DAG_VERIFY_VDF_STATUS_VALID).then_some(inputs),
                )
            }
        } else {
            (DAG_VERIFY_VDF_STATUS_INVALID, None)
        };
        let step = self
            .dag
            .lock()?
            .complete_verify_block_vdf(&snapshot, vdf_status)?;
        if let Some(inputs) = verified_inputs {
            self.vdf_proofs
                .remember(snapshot.fingerprint, request.block_rlp, inputs);
        }
        Ok(step)
    }

    /// Applies retained EVM gas facts to the active native verifier cursor.
    pub fn report_verify_block_gas(
        &self,
        report: DagVerifyBlockGasReport,
    ) -> Result<DagVerifyBlockSessionStep> {
        self.dag.lock()?.verify_block_session_report_gas(report)
    }
}
