//! Prices and caches gas estimates for queued transactions.

use super::*;

/// CXX-free request for one public transaction gas-estimation decision.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransactionServiceGasEstimationRequest {
    /// Canonical transaction identity.
    pub hash: H256,
    /// Gas declared by the transaction.
    pub declared_gas: u64,
    /// Proposal period that scopes cached estimation results.
    pub proposal_period: u64,
    /// Declared-gas threshold below which EVM execution is unnecessary.
    pub estimate_gas_limit: u64,
}

/// Native decision for a public gas-estimation request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TransactionServiceGasEstimationPlan {
    /// Use the transaction's declared gas without an EVM call.
    Declared { gas_used: u64 },
    /// Return the proposal-period cache entry and its opaque execution result.
    Cached { gas_used: u64, result_rlp: Vec<u8> },
    /// Execute the retained external EVM leaf and report the result separately.
    ExecuteEvm,
}

impl TransactionServiceState {
    /// Returns the runtime gas bid as selected by pool/proposal context.
    pub(crate) fn gas_price_bid(&self) -> [u8; 32] {
        self.gas_price_oracle
            .configured_bid_with(|| {
                self.queue
                    .min_gas_price_for_block_inclusion(self.proposal_dag_gas_limit)
            })
            .to_big_endian()
    }

    pub(crate) fn plan_gas_estimation(
        &self,
        request: TransactionServiceGasEstimationRequest,
    ) -> Result<TransactionServiceGasEstimationPlan> {
        ensure!(
            !request.hash.is_zero(),
            "TM_RUNTIME_GAS_ESTIMATION_HASH_ZERO"
        );
        if request.declared_gas <= request.estimate_gas_limit {
            return Ok(TransactionServiceGasEstimationPlan::Declared {
                gas_used: request.declared_gas,
            });
        }
        if let Some(cached) = self
            .sidecar
            .gas_estimation_cache_get(request.hash, request.proposal_period)
            .context("TM_RUNTIME_GAS_ESTIMATION_CACHE_GET")?
        {
            return Ok(TransactionServiceGasEstimationPlan::Cached {
                gas_used: cached.gas_used,
                result_rlp: cached.result_rlp,
            });
        }
        Ok(TransactionServiceGasEstimationPlan::ExecuteEvm)
    }

    pub(super) fn update_gas_prices(&mut self, gas_prices: Vec<U256>) {
        self.gas_price_oracle.update_from_gas_prices(gas_prices);
    }

    pub(super) fn store_gas_estimation(
        &mut self,
        result: TransactionServiceGasEstimationResult,
    ) -> Result<bool> {
        self.sidecar
            .gas_estimation_cache_insert(
                result.hash,
                result.proposal_period,
                result.gas_used,
                result.result_rlp,
            )
            .context("TM_RUNTIME_GAS_ESTIMATION_CACHE_STORE")
    }
}

pub(super) fn transaction_estimate_request(
    request: TransactionPackingEstimateRequest,
) -> Result<TransactionServiceEstimateRequest> {
    let entry = request.entry;
    let envelope = LegacyTransactionEnvelope::decode(&entry.rlp)
        .context("TM_RUNTIME_PACK_CANDIDATE_ENVELOPE_INSPECT_FAILED")?;
    envelope
        .cost()
        .context("TM_RUNTIME_PACK_CANDIDATE_ENVELOPE_INSPECT_FAILED")?;
    ensure!(
        envelope.hash == entry.hash,
        "TM_RUNTIME_PACK_CANDIDATE_HASH_MISMATCH"
    );
    let sender = envelope
        .sender
        .context("TM_RUNTIME_PACK_CANDIDATE_SENDER_MISSING")?;
    ensure!(
        sender == entry.sender,
        "TM_RUNTIME_PACK_CANDIDATE_SENDER_MISMATCH"
    );
    ensure!(
        envelope.nonce == entry.nonce,
        "TM_RUNTIME_PACK_CANDIDATE_NONCE_MISMATCH"
    );
    ensure!(
        envelope.gas_price == entry.gas_price,
        "TM_RUNTIME_PACK_CANDIDATE_GAS_PRICE_MISMATCH"
    );
    ensure!(
        envelope.gas == entry.gas,
        "TM_RUNTIME_PACK_CANDIDATE_GAS_MISMATCH"
    );
    ensure!(
        envelope.data.len() as u64 == entry.data_size,
        "TM_RUNTIME_PACK_CANDIDATE_DATA_SIZE_MISMATCH"
    );
    Ok(TransactionServiceEstimateRequest {
        hash: entry.hash,
        transaction_rlp: entry.rlp,
        declared_gas: entry.gas,
        sender,
        nonce: entry.nonce,
        gas_price: entry.gas_price,
        gas: entry.gas,
        receiver: envelope.receiver,
        value: envelope.value,
        data: envelope.data,
    })
}
