//! Converts historical consensus execution requests to borrowed C++ EVM host operations.

use super::{to_ffi_effect_id, to_native_effect_id};
use crate::application_host_bridge::application_host_ffi::*;
use anyhow::{ensure, Context, Result};
use rustaxa_consensus::consensus_application_runtime::{
    PillarAnchorStateReport, PillarAnchorStateRequest,
};
use rustaxa_consensus::{DagGasEstimateReport, DagGasEstimateRequest, DagGasEstimateResult};

pub(super) struct ExternalEvmPortAdapter<'a>(pub(super) &'a ExternalEvmPort);

impl<'a> ExternalEvmPortAdapter<'a> {
    pub(super) fn required(port: &'a cxx::UniquePtr<ExternalEvmPort>) -> Result<Self> {
        Ok(Self(port.as_ref().context("HISTORICAL_EVM_PORT_REQUIRED")?))
    }
}

impl rustaxa_consensus::ConsensusExecutionPort for ExternalEvmPortAdapter<'_> {
    fn load_final_chain_committed_state(
        &self,
        request: &rustaxa_consensus::FinalChainExternalEvmPreflightRequest,
    ) -> Result<rustaxa_consensus::FinalChainExternalEvmPreflightReport> {
        let report =
            self.0
                .consensus_load_final_chain_committed_state(&HostFinalChainPreflightRequest {
                    request_id: request.request_id,
                    next_period: request.next_period.as_u64(),
                    expected_prior_period: request.expected_prior.period.as_u64(),
                    expected_prior_state_root: request.expected_prior.state_root,
                    concrete_chain_identity: request.concrete_chain_identity,
                })?;
        Ok(rustaxa_consensus::FinalChainExternalEvmPreflightReport {
            request_id: report.request_id,
            state_api_epoch: report.state_api_epoch,
            committed: rustaxa_consensus::FinalChainExternalEvmCommittedStateDescriptor {
                period: report.committed_period.into(),
                state_root: report.committed_state_root,
            },
            concrete_provenance_rlp: report.concrete_provenance_rlp,
            pending_concrete_marker_rlp: report.pending_concrete_marker_rlp,
            succeeded: report.succeeded,
            error_code: report.error_code,
        })
    }

    fn estimate_dag_transaction_gas(
        &self,
        request: &DagGasEstimateRequest,
    ) -> Result<DagGasEstimateReport> {
        let (transaction_hashes, transaction_rlps) = request
            .transactions
            .iter()
            .map(|transaction| {
                (
                    DagHash {
                        hash: transaction.hash,
                    },
                    CanonicalBytes {
                        data: transaction.transaction_rlp.clone(),
                    },
                )
            })
            .unzip();
        let report = self
            .0
            .consensus_estimate_dag_transaction_gas(&HostDagGasBatch {
                effect_id: to_ffi_effect_id(request.effect_id),
                proposal_period: request.proposal_period,
                transaction_hashes,
                transaction_rlps,
                succeeded: false,
                observed_block: 0,
                gas_used: Vec::new(),
                result_rlps: Vec::new(),
                error_code: String::new(),
            })?;
        let hashes_match = report
            .transaction_hashes
            .iter()
            .map(|hash| hash.hash)
            .eq(request
                .transactions
                .iter()
                .map(|transaction| transaction.hash));
        let output_count = (report.gas_used.len(), report.result_rlps.len());
        let expected_output_count = if report.succeeded {
            (request.transactions.len(), request.transactions.len())
        } else {
            (0, 0)
        };
        ensure!(
            report.effect_id.generation == request.effect_id.generation
                && report.effect_id.sequence == request.effect_id.sequence
                && report.proposal_period == request.proposal_period
                && hashes_match
                && output_count == expected_output_count,
            "DAG gas executor changed identity/order or returned partial output"
        );
        Ok(DagGasEstimateReport {
            effect_id: to_native_effect_id(report.effect_id),
            succeeded: report.succeeded,
            observed_block: report.observed_block,
            estimates: report
                .transaction_hashes
                .into_iter()
                .zip(report.gas_used)
                .zip(report.result_rlps)
                .map(|((hash, gas_used), result_rlp)| DagGasEstimateResult {
                    hash: hash.hash,
                    gas_used,
                    result_rlp: result_rlp.data,
                })
                .collect(),
            error_code: report.error_code,
        })
    }

    fn load_pillar_anchor_state(
        &self,
        request: &PillarAnchorStateRequest,
    ) -> Result<PillarAnchorStateReport> {
        let report = self
            .0
            .consensus_load_pillar_anchor_state(&HostPillarAnchorStateRequest {
                effect_id: to_ffi_effect_id(request.effect_id),
                period: request.period,
            })?;
        Ok(PillarAnchorStateReport {
            effect_id: to_native_effect_id(report.effect_id),
            succeeded: report.succeeded,
            block_header_rlp: Vec::new(),
            state_root: [0; 32],
            bridge_root: report.bridge_root,
            bridge_epoch: report.bridge_epoch,
            validator_vote_counts: Vec::new(),
            signer_vote_counts: Vec::new(),
            total_eligible_vote_count: 0,
            error_code: report.error_code,
        })
    }

    fn load_system_transaction_facts(
        &self,
        request: &rustaxa_consensus::FinalChainSystemTransactionFactsRequest,
    ) -> Result<rustaxa_consensus::FinalChainSystemTransactionPlanFact> {
        let report =
            self.0
                .consensus_load_final_chain_system_facts(&HostFinalChainSystemFactsRequest {
                    request_id: request.request_id,
                    period: request.period.as_u64(),
                    is_pillar_block_period: request.is_pillar_block_period,
                    bridge_contract_address: request.bridge_contract_address,
                    block_gas_limit: request.block_gas_limit.as_u64(),
                })?;
        if !report.succeeded {
            anyhow::bail!("FINAL_CHAIN_SYSTEM_FACTS_FAILED: {}", report.error_code);
        }
        Ok(rustaxa_consensus::FinalChainSystemTransactionPlanFact {
            request_id: report.request_id,
            period: report.period.into(),
            bridge_contract_found: report.bridge_contract_found,
            bridge_contract_has_code: report.bridge_contract_has_code,
            should_finalize_epoch: report.should_finalize_epoch,
            system_account_nonce: rustaxa_types::FinalChainNonce::from_bytes(
                &report.system_account_nonce,
            )?,
            ..Default::default()
        })
    }

    fn execute_final_chain_transactions(
        &self,
        request: &rustaxa_consensus::FinalChainEvmExecutionRequest,
    ) -> Result<rustaxa_consensus::FinalChainEvmExecutionReport> {
        let report =
            self.0
                .consensus_execute_final_chain_transactions(&HostFinalChainExecutionRequest {
                    expected_state_api_epoch: request.state_api_epoch,
                    concrete_marker_rlp: request.concrete_marker_rlp.clone(),
                    block_author: request.block_author,
                    timestamp: request.timestamp,
                    block_gas_limit: request.block_gas_limit.as_u64(),
                    transactions: request
                        .transactions
                        .iter()
                        .map(|transaction| HostFinalChainTransactionInput {
                            sender: transaction.sender,
                            receiver_found: transaction.receiver.is_some(),
                            receiver: transaction.receiver.unwrap_or_default(),
                            nonce: transaction.nonce.to_bytes(),
                            value: transaction.value.to_fixed_be_bytes().to_vec(),
                            gas_price: transaction.gas_price.to_fixed_be_bytes().to_vec(),
                            gas_limit: transaction.gas_limit.as_u64(),
                            data: transaction.data.clone(),
                        })
                        .collect(),
                })?;
        ensure!(
            report.results.len() == request.transactions.len(),
            "FINAL_CHAIN_EXECUTION_RESULT_COUNT_MISMATCH"
        );
        Ok(rustaxa_consensus::FinalChainEvmExecutionReport {
            request_id: request.request_id,
            state_api_epoch: report.state_api_epoch,
            status: rustaxa_consensus::FINAL_CHAIN_EVM_REPORT_STATUS_SUCCESS,
            prior_state: request.prior_state,
            concrete_marker_rlp: request.concrete_marker_rlp.clone(),
            concrete_plan_hash: request.concrete_plan_hash,
            transactions_hash: request.transactions_hash,
            rewards_hash: request.rewards_hash,
            post_transaction_state_root: report.post_transaction_state_root,
            cumulative_gas_used: report.cumulative_gas_used.into(),
            results: report
                .results
                .into_iter()
                .zip(request.transactions.iter())
                .map(
                    |(result, transaction)| rustaxa_consensus::FinalChainEvmTransactionResult {
                        position: transaction.position,
                        hash: transaction.hash,
                        status: result.status,
                        gas_used: result.gas_used.into(),
                        cumulative_gas_used: result.cumulative_gas_used.into(),
                        receipt_rlp: result.receipt_rlp,
                        logs: result
                            .logs
                            .into_iter()
                            .map(|log| rustaxa_consensus::FinalChainEvmLog {
                                address: log.address,
                                topics: log
                                    .topics
                                    .into_iter()
                                    .map(|topic| rustaxa_consensus::FinalChainEvmLogTopic {
                                        topic: topic.topic,
                                    })
                                    .collect(),
                                data: log.data,
                            })
                            .collect(),
                        new_contract_address: result
                            .new_contract_address_found
                            .then_some(result.new_contract_address),
                        output: result.output,
                        code_error: result.code_error,
                        consensus_error: result.consensus_error,
                    },
                )
                .collect(),
        })
    }

    fn distribute_final_chain_rewards(
        &self,
        request: &rustaxa_consensus::FinalChainEvmRewardsRequest,
    ) -> Result<rustaxa_consensus::FinalChainEvmRewardsReport> {
        let report =
            self.0
                .consensus_distribute_final_chain_rewards(&HostFinalChainRewardsRequest {
                    expected_state_api_epoch: request.state_api_epoch,
                    concrete_marker_rlp: request.concrete_marker_rlp.clone(),
                    distribution_stats: request
                        .distribution_stats
                        .iter()
                        .map(|stats| HostRewardsStatsPeriod {
                            period: stats.period,
                            data: stats.data.clone(),
                        })
                        .collect(),
                })?;
        Ok(rustaxa_consensus::FinalChainEvmRewardsReport {
            request_id: request.request_id,
            state_api_epoch: report.state_api_epoch,
            period: request.period,
            status: rustaxa_consensus::FINAL_CHAIN_EVM_REWARDS_REPORT_STATUS_SUCCESS,
            prior_state: request.prior_state,
            post_transaction_state_root: request.post_transaction_state_root,
            post_rewards_state_root: report.post_rewards_state_root,
            concrete_marker_rlp: request.concrete_marker_rlp.clone(),
            concrete_plan_hash: request.concrete_plan_hash,
            transactions_hash: request.transactions_hash,
            rewards_hash: request.rewards_hash,
            concrete_projection_rlp: report.concrete_projection_rlp,
            concrete_projection_hash: report.concrete_projection_hash,
            concrete_provenance_rlp: Vec::new(),
            total_reward: report.total_reward,
        })
    }

    fn commit_final_chain_state(
        &self,
        request: &rustaxa_consensus::FinalChainExternalEvmStateCommitIntent,
    ) -> Result<rustaxa_consensus::FinalChainExternalEvmStateCommitResult> {
        let report =
            self.0
                .consensus_commit_final_chain_state(&HostFinalChainStateCommitRequest {
                    expected_state_api_epoch: request.state_api_epoch,
                    concrete_marker_rlp: request.concrete_marker_rlp.clone(),
                    concrete_projection_rlp: request.concrete_projection_rlp.clone(),
                    concrete_projection_hash: request.concrete_projection_hash,
                    concrete_provenance_rlp: request.concrete_provenance_rlp.clone(),
                })?;
        Ok(rustaxa_consensus::FinalChainExternalEvmStateCommitResult {
            request_id: request.request_id,
            state_api_epoch: report.state_api_epoch,
            plan_id: request.plan_id,
            period: request.period,
            publication_block_hash: request.publication_block_hash,
            prior_state: request.prior_state,
            post_transaction_state_root: request.post_transaction_state_root,
            post_rewards_state_root: request.post_rewards_state_root,
            concrete_marker_rlp: request.concrete_marker_rlp.clone(),
            concrete_projection_rlp: request.concrete_projection_rlp.clone(),
            concrete_projection_hash: request.concrete_projection_hash,
            concrete_provenance_rlp: report.concrete_provenance_rlp,
            committed_state: report.committed_state_found.then_some(
                rustaxa_consensus::FinalChainExternalEvmCommittedStateDescriptor {
                    period: report.committed_period.into(),
                    state_root: report.committed_state_root,
                },
            ),
            status: report.status,
            error_code: report.error_code,
        })
    }

    fn discard_final_chain_state(
        &self,
        request: &rustaxa_consensus::FinalChainExternalEvmDiscardRequest,
    ) -> Result<rustaxa_consensus::FinalChainExternalEvmDiscardReport> {
        let report = self.0.consensus_discard_final_chain_state(
            &request.concrete_marker_rlp,
            request.expected_state_api_epoch,
        )?;
        Ok(rustaxa_consensus::FinalChainExternalEvmDiscardReport {
            request_id: request.request_id,
            previous_state_api_epoch: request.expected_state_api_epoch,
            state_api_epoch: report.state_api_epoch,
            period: request.period,
            concrete_marker_rlp: request.concrete_marker_rlp.clone(),
            marker_hash: request.marker_hash,
            prior_state: request.prior_state,
            committed_state: rustaxa_consensus::FinalChainExternalEvmCommittedStateDescriptor {
                period: report.committed_period.into(),
                state_root: report.committed_state_root,
            },
            succeeded: report.succeeded,
            error_code: report.error_code,
        })
    }
}
