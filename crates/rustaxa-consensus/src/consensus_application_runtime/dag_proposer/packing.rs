//! Packs the proposer transaction set and completes any gas estimates.

use super::*;
use rustaxa_types::validator_signals::consensus::{DAG_GAS, DAG_MEMBERS};
use rustaxa_types::validator_signals::metrics_enabled;

impl ConsensusApplicationRuntime {
    #[allow(
        clippy::too_many_arguments,
        reason = "Packing uses the current attempt, transactions, and the proposer ports."
    )]
    pub(super) fn pack_dag_proposal<'a, P, T, E>(
        &self,
        generation: u64,
        session_id: u64,
        step: &mut crate::dag_service::DagProposerSessionStep,
        services: ConsensusRuntimeServices<'_>,
        process: &P,
        transport: &T,
        execution: &E,
        opportunity: Option<FilterOpportunity>,
        owner_generation: &mut Option<u64>,
        mutation: impl Fn(&mut Option<u64>) -> Result<ApplicationOperationScope<'a>>,
        callback: impl Fn(Option<u64>) -> Result<ApplicationOperationScope<'a>>,
    ) -> Result<u64>
    where
        P: ConsensusProcessPort,
        T: ConsensusTransportPort,
        E: ConsensusExecutionPort,
    {
        let ConsensusRuntimeServices {
            pbft,
            dag,
            final_chain,
        } = services;
        ensure!(
            matches!(step.action, DagProposerSessionAction::PackTransactions),
            "CONSENSUS_DAG_PROPOSER_EXPECTED_PACK"
        );
        let (dag_gas_limit, pbft_gas_limit) =
            self.dag_proposer_config.gas_limits(step.proposal_period);
        {
            let weight_limit = self
                .dag_proposer_config
                .proposal_weight_limit(step.proposal_period);
            let _operation = mutation(owner_generation)?;
            dag.configure_proposer_gas_policy(
                session_id,
                weight_limit,
                pbft_gas_limit,
                dag_gas_limit,
            )
        }?;
        let (pack, committed_period) = {
            let status = {
                let _operation = callback(*owner_generation)?;
                transport.transport_status()
            };
            let now = {
                let _operation = callback(*owner_generation)?;
                if let Some(limit) = opportunity {
                    limit.check(generation, process, pbft)?;
                }
                process.now_millis()
            };
            let _scope = mutation(owner_generation)?;
            let committed_period = final_chain.last_block_number()?;
            let request = DagProposerPackPrepareRequest {
                session_id,
                network_throttled: pbft.network_service().pbft_sync_status(now)?.active
                    || status.packet_queue_over_limit,
                min_transaction_gas: 21_000,
                estimate_gas_limit: 200_000,
                last_block_number: committed_period,
            };
            (dag.prepare_proposer_pack(request)?, committed_period)
        };
        *step = pack.session;
        if !pack.estimate_requests.is_empty() {
            if opportunity.is_some() {
                return Err(DagProposerStale.into());
            }
            let (effect_id, estimate_generation) = {
                let _scope = mutation(owner_generation)?;
                (self.next_effect_in_scope(generation)?, *owner_generation)
            };
            let request = DagGasEstimateRequest {
                effect_id,
                proposal_period: step.proposal_period,
                transactions: pack
                    .estimate_requests
                    .into_iter()
                    .map(|value| DagGasEstimateInput {
                        hash: value.hash.0,
                        transaction_rlp: value.transaction_rlp,
                    })
                    .collect(),
            };
            let (response_id, estimates) = match &self.composition {
                ApplicationComposition::Production(source) => {
                    let Some(report) =
                        execution.estimate_owned_dag_transaction_gas(OwnedDagGasRequest {
                            source,
                            generation: estimate_generation
                                .context("PRODUCTION_DAG_GAS_GENERATION_MISSING")?,
                            committed_period,
                            origin: OwnedDagGasOrigin::Pack(session_id),
                            request: &request,
                        })?
                    else {
                        return Err(DagProposerStale.into());
                    };
                    let estimates = report
                        .estimates
                        .into_iter()
                        .map(|estimate| TransactionPackingEstimate {
                            hash: estimate.hash.into(),
                            gas_used: estimate.gas_used,
                            last_block_number: committed_period,
                            result_rlp: Vec::new(),
                        })
                        .collect::<Vec<_>>();
                    (report.effect_id, estimates)
                }
                ApplicationComposition::Historical => {
                    let report = execution.estimate_dag_transaction_gas(&request)?;
                    self.validate_report_in_scope(effect_id, report.effect_id)?;
                    ensure!(
                        report.succeeded,
                        "CONSENSUS_DAG_GAS_FAILED: {}",
                        report.error_code
                    );
                    let estimates = report
                        .estimates
                        .into_iter()
                        .map(|estimate| TransactionPackingEstimate {
                            hash: estimate.hash.into(),
                            gas_used: estimate.gas_used,
                            last_block_number: report.observed_block,
                            result_rlp: estimate.result_rlp,
                        })
                        .collect();
                    (report.effect_id, estimates)
                }
            };
            ensure!(
                estimates.len() == request.transactions.len(),
                "CONSENSUS_DAG_GAS_COUNT_MISMATCH"
            );
            let _scope = mutation(owner_generation)?;
            self.validate_report_in_scope(effect_id, response_id)?;
            *step = dag.finalize_proposer_pack(session_id, estimates)?.session;
        }

        if metrics_enabled() {
            DAG_MEMBERS.observe_value(1, step.selected_transactions.len() as u64);
            DAG_GAS.set(
                0,
                step.selected_transactions
                    .iter()
                    .map(|value| value.gas_used)
                    .sum(),
            );
            DAG_GAS.set(1, dag_gas_limit);
        }
        Ok(committed_period)
    }
}
