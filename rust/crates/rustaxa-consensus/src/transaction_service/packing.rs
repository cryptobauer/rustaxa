//! Prepares and completes proposal packing against a coherent queue observation.

use super::*;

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
/// Construction decodes and cross-checks the canonical queue payload while the
/// transaction lock is held. Bridge conversion is therefore infallible and a
/// malformed queue entry cannot strand the paired DAG and packing cursors.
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

/// Complete native output of compatibility pack preparation.
///
/// All payloads are owned and validated before the transaction lock is
/// released. A non-empty estimate list means the native compatibility cursor
/// remains active; otherwise preparation is terminal.
#[derive(Clone, Debug)]
pub struct TransactionServiceCompatibilityPackPrepared {
    /// Compatibility-session candidates that still need estimator input.
    pub request_estimates: Vec<TransactionServiceEstimateRequest>,
    /// Deterministic selections already accepted without external estimation.
    pub selected_transactions: Vec<TransactionPackingSelection>,
    /// Hashes demoted by the runtime session outcome.
    pub demoted_hashes: Vec<H256>,
    /// Whether planner stop condition was triggered.
    pub stopped: bool,
}

/// Complete native output of compatibility pack finalization.
///
/// Selections and demotions preserve planner order. Construction succeeds only
/// after the exact owner, input count, and hash sequence are validated.
#[derive(Clone, Debug)]
pub struct TransactionServiceCompatibilityPackFinalized {
    /// Deterministic selected proposals with canonical RLP payloads.
    pub selected_transactions: Vec<TransactionPackingSelection>,
    /// Hashes demoted by the runtime session outcome.
    pub demoted_hashes: Vec<H256>,
    /// Whether planner stop condition was triggered.
    pub stopped: bool,
}

/// CXX-free inputs for one compatibility transaction-packing session.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransactionServiceCompatibilityPackRequest {
    /// Maximum cumulative proposal gas weight.
    pub weight_limit: u64,
    /// Minimum gas charged when deriving the candidate snapshot bound.
    pub min_transaction_gas: u64,
    /// Proposal period used for cache and shard selection.
    pub proposal_period: u64,
    /// Declared-gas ceiling below which EVM execution is unnecessary.
    pub estimate_gas_limit: u64,
    /// FinalChain head recorded on queue demotions.
    pub last_block_number: u64,
    /// Number of configured transaction shards.
    pub total_shards: u16,
    /// Local transaction shard.
    pub node_shard: u16,
    /// Periods per transaction-shard rotation.
    pub shard_period_interval: u64,
}

/// CXX-free external estimate for a pending compatibility pack.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransactionServicePackEstimate {
    /// Candidate identity, validated against the pending cursor.
    pub hash: H256,
    /// Gas used by the retained external EVM executor.
    pub gas_used: u64,
    /// FinalChain head associated with any resulting demotion.
    pub last_block_number: u64,
    /// Opaque execution-result RLP retained by the native cache.
    pub result_rlp: Vec<u8>,
}

/// CXX-free opaque gas-estimation cache insertion.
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
        params: crate::dag_service::DagProposerPackParameters,
        min_transaction_gas: u64,
        estimate_gas_limit: u64,
        last_block_number: u64,
    ) -> Result<TransactionServiceProposerPackPrepared> {
        let outcome = self.prepare_proposer_pack_for_owner(
            owner,
            params.weight_limit,
            min_transaction_gas,
            params.proposal_period,
            estimate_gas_limit,
            last_block_number,
            params.total_transaction_shards,
            params.node_transaction_shard,
            params.shard_period_interval,
        )?;
        Ok(TransactionServiceProposerPackPrepared {
            request_estimates: outcome.request_estimates,
            selected_transactions: outcome.selected_transactions,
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
        let outcome = self.finalize_proposer_pack_for_owner(owner, estimates)?;
        Ok(TransactionServiceProposerPackFinalized {
            selected_transactions: outcome.selected_transactions,
        })
    }

    /// Prepares owner-scoped proposer packing with compatibility demotion metadata.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_proposer_pack_for_owner(
        &mut self,
        owner: TransactionPackingOwner,
        weight_limit: u64,
        min_transaction_gas: u64,
        proposal_period: u64,
        estimate_gas_limit: u64,
        last_block_number: u64,
        total_shards: u16,
        node_shard: u16,
        shard_period_interval: u64,
    ) -> Result<TransactionServiceCompatibilityPackPrepared> {
        let candidate_limit = TransactionPackingService::candidate_limit(
            weight_limit,
            min_transaction_gas,
            total_shards,
            node_shard,
            shard_period_interval,
        )?;
        let candidates = self
            .queue
            .ordered_transactions(candidate_limit)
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
        if !step.request_estimates.is_empty() {
            self.transaction_packing
                .acknowledge_demotions(owner, demoted_hashes.to_vec())?;
        }
        let mut ordered_demoted_hashes = step.acknowledged_demotions.clone();
        ordered_demoted_hashes.extend(demoted_hashes);

        Ok(TransactionServiceCompatibilityPackPrepared {
            request_estimates,
            selected_transactions,
            demoted_hashes: ordered_demoted_hashes,
            stopped: step.stopped,
        })
    }

    /// Finalizes an owner-scoped estimate sequence and returns compatibility metadata.
    pub(crate) fn finalize_proposer_pack_for_owner(
        &mut self,
        owner: TransactionPackingOwner,
        estimates: Vec<TransactionPackingEstimate>,
    ) -> Result<TransactionServiceCompatibilityPackFinalized> {
        let step = self
            .transaction_packing
            .finalize(owner, estimates)
            .context("TM_RUNTIME_PACK_FINALIZE")?;
        let (selected_transactions, demoted_hashes) =
            apply_packing_step_effects(self, &step, "TM_RUNTIME_PACK_FINALIZE")?;
        let mut ordered_demoted_hashes = step.acknowledged_demotions;
        ordered_demoted_hashes.extend(demoted_hashes);
        Ok(TransactionServiceCompatibilityPackFinalized {
            selected_transactions,
            demoted_hashes: ordered_demoted_hashes,
            stopped: step.stopped,
        })
    }

    /// Aborts one active owner session from Rust proposer packing.
    pub(crate) fn abort_proposer_pack(&mut self, owner: TransactionPackingOwner) -> Result<bool> {
        self.transaction_packing.abort(owner)
    }
}

fn apply_packing_step_effects(
    runtime: &mut TransactionServiceState,
    step: &crate::transaction_packing_service::TransactionPackingStep,
    cache_context: &'static str,
) -> Result<(Vec<TransactionPackingSelection>, Vec<H256>)> {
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
