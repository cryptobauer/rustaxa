//! Checks the transaction gas of an ingress DAG block.

use super::*;

impl ConsensusIngressService {
    pub(super) fn verify_dag_ingress_gas<E: ConsensusExecutionPort>(
        &self,
        operation: &production_application::ApplicationOperationScope<'_>,
        execution: &E,
        step: &crate::dag_service::DagVerifyBlockSessionStep,
        block_hash: H256,
        block_gas_estimation: u64,
        resolved_transactions: &[DagAddBlockTransactionPayload],
    ) -> Result<crate::dag_service::DagVerifyBlockSessionStep> {
        let (mut estimated_transactions_weight, estimate_requests) =
            plan_dag_verification_gas(resolved_transactions)?;
        if !estimate_requests.is_empty() {
            let effect_id = self.runtime.next_operation_effect()?;
            let request = crate::DagGasEstimateRequest {
                effect_id,
                proposal_period: step.proposal_period,
                transactions: estimate_requests,
            };
            let (reported_id, estimates): (_, Vec<_>) = match &self.composition {
                production_application::ApplicationComposition::Production(source) => {
                    let report = execution
                        .estimate_owned_dag_transaction_gas(OwnedDagGasRequest {
                            source,
                            generation: operation
                                .generation()
                                .context("PRODUCTION_DAG_GAS_GENERATION_MISSING")?,
                            committed_period: self.final_chain.last_block_number()?,
                            origin: OwnedDagGasOrigin::Verify {
                                scope: operation,
                                cursor_id: step.cursor_id,
                                block_hash,
                            },
                            request: &request,
                        })?
                        .context("PRODUCTION_DAG_GAS_VERIFICATION_UNAVAILABLE")?;
                    (
                        report.effect_id,
                        report
                            .estimates
                            .into_iter()
                            .map(|v| (v.hash, v.gas_used))
                            .collect(),
                    )
                }
                production_application::ApplicationComposition::Historical => {
                    let report = execution.estimate_dag_transaction_gas(&request)?;
                    self.runtime
                        .validate_operation_report(effect_id, report.effect_id)?;
                    ensure!(
                        report.succeeded,
                        "DAG_BLOCK_INGRESS_GAS_FAILED: {}",
                        report.error_code
                    );
                    (
                        report.effect_id,
                        report
                            .estimates
                            .into_iter()
                            .map(|v| (v.hash, v.gas_used))
                            .collect(),
                    )
                }
            };
            self.runtime
                .validate_operation_report(effect_id, reported_id)?;
            ensure!(
                estimates.len() == request.transactions.len()
                    && estimates
                        .iter()
                        .zip(&request.transactions)
                        .all(|((hash, _), input)| *hash == input.hash),
                "DAG_BLOCK_INGRESS_GAS_SEQUENCE_MISMATCH"
            );
            estimated_transactions_weight = estimates
                .into_iter()
                .try_fold(estimated_transactions_weight, |sum, (_, gas)| {
                    sum.checked_add(gas)
                })
                .context("DAG_BLOCK_INGRESS_GAS_OVERFLOW")?;
        }
        self.dag_transaction
            .report_verify_block_gas(DagVerifyBlockGasReport {
                block_gas_estimation,
                estimated_transactions_weight,
                dag_gas_limit: self.runtime.dag_gas_limit(step.proposal_period),
                pbft_gas_limit: self.runtime.pbft_gas_limit(step.proposal_period),
            })
    }
}
