//! Prepares and completes proposal packing against a coherent queue observation.

use super::*;
use rustaxa_types::validator_signals::consensus::{DAG_MEMBERS, DAG_PACK_STOP};
use rustaxa_types::validator_signals::metrics_enabled;

/// Prepared transaction owner output returned by one proposer-packing step.
#[derive(Clone, Debug)]
pub(crate) struct TransactionServiceProposerPackPrepared {
    /// Candidates that still need estimator input from the compatibility EVM boundary.
    pub request_estimates: Vec<TransactionServiceEstimateRequest>,
    /// Deterministic selections already accepted without external estimation.
    pub selected_transactions: Vec<TransactionPackingSelection>,
}

/// Executor-ready transaction candidate returned across the unlocked EVM boundary.
///
/// The service checks the payload against queue metadata under the lock.
/// The estimator can then use the owned request after the lock is released.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransactionServiceEstimateRequest {
    /// Canonical transaction identity.
    pub hash: H256,
    /// Canonical signed transaction RLP for the concrete EVM leaf.
    pub transaction_rlp: Vec<u8>,
    /// Declared transaction gas used by legacy estimator routing.
    pub declared_gas: u64,
    /// Recovered sender, validated against queue metadata.
    pub sender: ethereum_types::H160,
    /// Transaction nonce.
    pub nonce: U256,
    /// Transaction gas price.
    pub gas_price: U256,
    /// Transaction gas limit.
    pub gas: u64,
    /// Optional receiver; `None` denotes contract creation.
    pub receiver: Option<ethereum_types::H160>,
    /// Transaction value.
    pub value: U256,
    /// Calldata or initcode.
    pub data: Vec<u8>,
}

/// Finalized proposer-packing output after all required estimator results are known.
#[derive(Clone, Debug)]
pub(crate) struct TransactionServiceProposerPackFinalized {
    /// Deterministic selected proposals with canonical RLP payloads.
    pub selected_transactions: Vec<TransactionPackingSelection>,
}

/// Gas estimate and result bytes to cache for one proposal period.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransactionServiceGasEstimationResult {
    /// Canonical transaction identity.
    pub hash: H256,
    /// Proposal period forming the cache key.
    pub proposal_period: u64,
    /// Estimated gas used.
    pub gas_used: u64,
    /// Opaque external execution-result RLP.
    pub result_rlp: Vec<u8>,
}

impl TransactionServiceState {
    /// Prepares owner-scoped proposer packing from a validated queue/cache snapshot.
    ///
    /// Candidate payloads are decoded and cross-checked before any executor
    /// request escapes. Queue demotions and cache writes publish from cloned
    /// next state only after every effect succeeds. An estimate-needed result
    /// retains the exact packing owner; immediate results leave it inactive.
    pub(crate) fn prepare_proposer_pack(
        &mut self,
        owner: TransactionPackingOwner,
        params: crate::dag::service::DagProposerPackParameters,
        min_transaction_gas: u64,
        estimate_gas_limit: u64,
        last_block_number: u64,
    ) -> Result<TransactionServiceProposerPackPrepared> {
        let crate::dag::service::DagProposerPackParameters {
            weight_limit,
            proposal_period,
            total_transaction_shards: total_shards,
            node_transaction_shard: node_shard,
            sender_rotation,
            shard_period_interval,
        } = params;
        let candidate_limit = TransactionPackingService::candidate_limit(
            weight_limit,
            min_transaction_gas,
            total_shards,
            node_shard,
            shard_period_interval,
        )?;
        // Keep the existing prefix for shard filtering and uncongested queues.
        let rotation = if total_shards == 1 && self.queue.size() > candidate_limit {
            sender_rotation
        } else {
            0
        };
        let candidates = self
            .queue
            .proposal_transactions(candidate_limit, rotation)
            .into_iter()
            .map(|entry| {
                let cached_gas_used = self
                    .sidecar
                    .gas_estimation_cache_get(entry.hash, proposal_period)
                    .context("TM_RUNTIME_PACK_GAS_ESTIMATION_CACHE_GET")?
                    .map(|cached| cached.gas_used);
                Ok((entry, cached_gas_used))
            })
            .collect::<Result<Vec<_>>>()?;
        if metrics_enabled() {
            DAG_MEMBERS.observe_value(0, self.queue.size());
        }
        let step = self
            .transaction_packing
            .prepare(TransactionPackingRequest {
                owner,
                weight_limit,
                min_transaction_gas,
                proposal_period,
                estimate_gas_limit,
                last_block_number,
                total_shards,
                node_shard,
                shard_period_interval,
                candidates: candidates
                    .into_iter()
                    .map(|(entry, cached_gas_used)| TransactionPackingCandidate {
                        entry,
                        cached_gas_used,
                    })
                    .collect(),
            })
            .context("TM_RUNTIME_PACK_PREPARE")?;

        let request_estimates = match step
            .request_estimates
            .iter()
            .cloned()
            .map(transaction_estimate_request)
            .collect::<Result<Vec<_>>>()
        {
            Ok(requests) => requests,
            Err(error) => {
                let _ = self.transaction_packing.abort(owner);
                return Err(error);
            }
        };
        let (selected_transactions, demoted_hashes) =
            match apply_packing_step_effects(self, &step, "TM_RUNTIME_PACK_PREPARE") {
                Ok(outcome) => outcome,
                Err(error) => {
                    let _ = self.transaction_packing.abort(owner);
                    return Err(error);
                }
            };
        if step.request_estimates.is_empty() {
            DAG_PACK_STOP.increment(usize::from(step.stopped));
        } else {
            self.transaction_packing
                .acknowledge_demotions(owner, demoted_hashes)?;
        }
        Ok(TransactionServiceProposerPackPrepared {
            request_estimates,
            selected_transactions,
        })
    }

    /// Finalizes an exact owner-scoped estimate sequence and publishes its effects.
    ///
    /// Count, ordering, hash, or owner mismatches return without publishing
    /// queue/cache state. Successful demotion and cache effects are precomputed
    /// on clones and then installed together before selected canonical payloads
    /// are returned to the application root.
    pub(crate) fn finalize_proposer_pack(
        &mut self,
        owner: TransactionPackingOwner,
        estimates: Vec<TransactionPackingEstimate>,
    ) -> Result<TransactionServiceProposerPackFinalized> {
        let step = self
            .transaction_packing
            .finalize(owner, estimates)
            .context("TM_RUNTIME_PACK_FINALIZE")?;
        let (selected_transactions, _) =
            apply_packing_step_effects(self, &step, "TM_RUNTIME_PACK_FINALIZE")?;
        DAG_PACK_STOP.increment(usize::from(step.stopped));
        Ok(TransactionServiceProposerPackFinalized {
            selected_transactions,
        })
    }

    /// Aborts one active owner session from Rust proposer packing.
    pub(crate) fn abort_proposer_pack(&mut self, owner: TransactionPackingOwner) -> Result<bool> {
        self.transaction_packing.abort(owner)
    }
}

fn apply_packing_step_effects(
    runtime: &mut TransactionServiceState,
    step: &crate::transaction::packing::TransactionPackingStep,
    cache_context: &'static str,
) -> Result<(Vec<TransactionPackingSelection>, Vec<H256>)> {
    if step.effects.is_empty() {
        return Ok((step.selected.clone(), Vec::new()));
    }
    let mut next_queue = runtime.queue.clone();
    let mut next_sidecar = runtime.sidecar.clone();
    let mut demoted_hashes = Vec::new();
    for effect in &step.effects {
        match effect {
            TransactionPackingEffect::Demote(intent) => {
                let outcome = next_queue.demote(intent.hash, intent.last_block_number);
                if matches!(outcome.status, TransactionQueueDemoteStatus::Demoted) {
                    demoted_hashes.push(intent.hash);
                }
            }
            TransactionPackingEffect::CacheInsert(intent) => {
                next_sidecar
                    .gas_estimation_cache_insert(
                        intent.hash,
                        intent.proposal_period,
                        intent.gas_used,
                        intent.result_rlp.clone(),
                    )
                    .context(cache_context)?;
            }
        }
    }
    runtime.queue = next_queue;
    runtime.sidecar = next_sidecar;
    Ok((step.selected.clone(), demoted_hashes))
}
