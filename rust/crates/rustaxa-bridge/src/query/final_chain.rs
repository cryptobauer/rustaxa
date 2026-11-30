//! Converts finalized account, block, DPoS, call, and trace queries to public CXX carriers.

use super::query_number_lookup_to_ffi;
use crate::ffi::{rustaxa_ffi, BridgeConsensusQueryApi};
use anyhow::Result;

fn native_call_request_from_ffi(
    request: rustaxa_ffi::FinalChainNativeCall,
) -> Result<rustaxa_consensus::FinalChainCallRequest> {
    Ok(rustaxa_consensus::FinalChainCallRequest {
        block_number: request.block_number.into(),
        sender: request.sender,
        receiver: request.receiver_found.then_some(request.receiver),
        value: rustaxa_types::FinalChainTransactionValue::try_from(request.value.as_slice())
            .map_err(|_| anyhow::anyhow!("FINAL_CHAIN_TRANSACTION_VALUE_EXCEEDS_U256"))?,
        gas_price: rustaxa_types::FinalChainGasPrice::try_from(request.gas_price.as_slice())
            .map_err(|_| anyhow::anyhow!("FINAL_CHAIN_GAS_PRICE_EXCEEDS_U256"))?,
        gas_limit: request.gas_limit.into(),
        input: request.input,
    })
}

fn native_call_outcome_to_ffi(
    outcome: rustaxa_types::FinalChainCallOutcome,
) -> rustaxa_ffi::FinalChainNativeCallOutcome {
    rustaxa_ffi::FinalChainNativeCallOutcome {
        code_retval: outcome.code_retval,
        logs: outcome
            .logs
            .into_iter()
            .map(|log| rustaxa_ffi::FinalChainNativeCallLog {
                address: log.address,
                topics: log
                    .topics
                    .into_iter()
                    .map(|topic| rustaxa_ffi::FinalChainNativeCallLogTopic { topic })
                    .collect(),
                data: log.data,
            })
            .collect(),
        gas_used: outcome.gas_used.as_u64(),
        code_err: outcome.code_err,
        consensus_err: outcome.consensus_err,
    }
}

fn final_chain_block_view_to_ffi(
    view: rustaxa_consensus::FinalChainBlockView,
) -> rustaxa_ffi::FinalChainBlockView {
    rustaxa_ffi::FinalChainBlockView {
        found: view.found,
        number: view.number,
        hash: view.hash,
        parent_hash: view.parent_hash,
        author: view.author,
        state_root: view.state_root,
        transactions_root: view.transactions_root,
        receipts_root: view.receipts_root,
        log_bloom: view.log_bloom,
        gas_used: view.gas_used,
        total_reward: view.total_reward,
        header_rlp: view.header_rlp,
        stored_header_rlp: view.stored_header_rlp,
        has_pbft_hash: view.has_pbft_hash,
        pbft_block_hash: view.pbft_block_hash,
    }
}

impl BridgeConsensusQueryApi {
    /// Reads one field at an authenticated Rust-owned account checkpoint.
    pub fn consensus_query_finalized_account(
        &self,
        field: rustaxa_ffi::FinalizedAccountField,
        latest: bool,
        period: u64,
        address: &[u8; 20],
        storage_key: &[u8; 32],
    ) -> Result<rustaxa_ffi::FinalizedAccountView> {
        use rustaxa_ffi::FinalizedAccountField;
        let api = match &self.0 {
            crate::ffi::QueryBackend::Production(api) => api,
            #[cfg(feature = "production_integration_test")]
            crate::ffi::QueryBackend::Historical(_) => {
                anyhow::bail!("PRODUCTION_QUERY_CLIENT_REQUIRED")
            }
        };
        let period = (!latest).then_some(period);
        let mut view = rustaxa_ffi::FinalizedAccountView {
            found: false,
            nonce: Vec::new(),
            balance: Vec::new(),
            storage_root: [0; 32],
            code_hash: [0; 32],
            code_size: 0,
            storage_word: [0; 32],
            code: Vec::new(),
        };
        match field {
            FinalizedAccountField::Account => {
                if let Some(account) = api.finalized_account(period, *address)? {
                    view.found = true;
                    view.nonce = account.nonce.to_bytes();
                    view.balance = account.balance.value().to_bytes_be();
                    anyhow::ensure!(
                        view.nonce.len() <= 32 && view.balance.len() <= 32,
                        "PRODUCTION_QUERY_ACCOUNT_EXCEEDS_U256"
                    );
                    view.storage_root = account.storage_root.unwrap_or_default();
                    view.code_hash = account.code_hash.unwrap_or_default();
                    view.code_size = account.code_size;
                }
            }
            FinalizedAccountField::Storage => {
                view.storage_word = api.finalized_storage(period, *address, *storage_key)?;
            }
            FinalizedAccountField::Code => view.code = api.finalized_code(period, *address)?,
            _ => anyhow::bail!("PRODUCTION_QUERY_ACCOUNT_FIELD_INVALID"),
        }
        Ok(view)
    }

    /// Returns a stable FinalChain public block view by finalized block number.
    pub fn consensus_query_final_chain_block_by_number(
        &self,
        number: u64,
    ) -> Result<rustaxa_ffi::FinalChainBlockView> {
        crate::ffi::dispatch_client!(self, QueryBackend, api, {
            api.final_chain_block_by_number(number)
                .map(final_chain_block_view_to_ffi)
        })
    }

    /// Returns the finalized FinalChain block number for a block hash.
    pub fn consensus_query_final_chain_block_number_by_hash(
        &self,
        block_hash: &[u8; 32],
    ) -> Result<rustaxa_ffi::FinalChainBlockNumberLookup> {
        crate::ffi::dispatch_client!(self, QueryBackend, api, {
            api.final_chain_block_number_by_hash(*block_hash)
                .map(query_number_lookup_to_ffi)
        })
    }

    /// Returns the latest finalized FinalChain block number.
    pub fn consensus_query_final_chain_last_block_number(&self) -> Result<u64> {
        crate::ffi::dispatch_client!(self, QueryBackend, api, {
            api.final_chain_last_block_number()
        })
    }

    /// Returns one validator's eligible vote count from native FinalChain state.
    pub fn consensus_query_final_chain_dpos_eligible_vote_count(
        &self,
        block_number: u64,
        address: &[u8; 20],
    ) -> Result<u64> {
        crate::ffi::dispatch_client!(self, QueryBackend, api, {
            api.final_chain_dpos_eligible_vote_count(block_number, *address)
        })
    }

    /// Returns the total eligible vote count from native FinalChain state.
    pub fn consensus_query_final_chain_dpos_eligible_total_vote_count(
        &self,
        block_number: u64,
    ) -> Result<u64> {
        crate::ffi::dispatch_client!(self, QueryBackend, api, {
            api.final_chain_dpos_eligible_total_vote_count(block_number)
        })
    }

    /// Returns validator stakes in canonical address order.
    pub fn consensus_query_final_chain_dpos_validators_total_stakes(
        &self,
        block_number: u64,
    ) -> Result<Vec<rustaxa_ffi::DposValidatorStake>> {
        crate::ffi::dispatch_client!(self, QueryBackend, api, {
            Ok(api
                .final_chain_dpos_validators_total_stakes(block_number)?
                .into_iter()
                .map(|stake| rustaxa_ffi::DposValidatorStake {
                    address: stake.address,
                    stake: stake.stake,
                })
                .collect())
        })
    }

    /// Reads one DPoS metric at an exact finalized period.
    pub fn consensus_query_final_chain_dpos_period_value(
        &self,
        block_number: u64,
        metric: rustaxa_ffi::DposPeriodMetric,
    ) -> Result<rustaxa_ffi::DposPeriodValue> {
        use rustaxa_ffi::DposPeriodMetric;
        crate::ffi::dispatch_client!(self, QueryBackend, api, {
            let mut value = rustaxa_ffi::DposPeriodValue {
                number: 0,
                amount: Vec::new(),
            };
            match metric {
                DposPeriodMetric::Delegated => {
                    value.amount = api.final_chain_dpos_total_amount_delegated(block_number)?
                }
                DposPeriodMetric::Yield => {
                    value.number = api.final_chain_dpos_yield(block_number)?
                }
                DposPeriodMetric::Supply => {
                    value.amount = api.final_chain_dpos_total_supply(block_number)?
                }
                _ => anyhow::bail!("DPOS_PERIOD_METRIC_INVALID"),
            }
            Ok(value)
        })
    }

    /// Executes a finalized call or a disposable structured trace.
    /// A trace uses the committed checkpoint before the requested block.
    pub fn consensus_query_final_chain_native_call(
        &self,
        request: rustaxa_ffi::FinalChainNativeCall,
        trace_request_rlp: &[u8],
    ) -> Result<rustaxa_ffi::FinalChainNativeCallOutcome> {
        if !trace_request_rlp.is_empty() {
            let api = match &self.0 {
                crate::ffi::QueryBackend::Production(api) => api,
                #[cfg(feature = "production_integration_test")]
                crate::ffi::QueryBackend::Historical(_) => {
                    anyhow::bail!("PRODUCTION_TRACE_OWNER_REQUIRED")
                }
            };
            return Ok(native_call_outcome_to_ffi(
                rustaxa_types::FinalChainCallOutcome {
                    code_retval: api
                        .final_chain_structured_trace(request.block_number, trace_request_rlp)?,
                    ..Default::default()
                },
            ));
        }
        crate::ffi::dispatch_client!(self, QueryBackend, api, {
            Ok(native_call_outcome_to_ffi(api.final_chain_native_call(
                native_call_request_from_ffi(request)?,
            )?))
        })
    }

    /// Returns finalized block numbers whose Rust FinalChain bloom index contains the query bloom.
    #[cfg(feature = "production_integration_test")]
    pub fn consensus_query_final_chain_blocks_with_bloom(
        &self,
        bloom: &[u8; 256],
        from: u64,
        to: u64,
    ) -> Result<Vec<u64>> {
        crate::ffi::dispatch_client!(self, QueryBackend, api, {
            api.final_chain_blocks_with_bloom(*bloom, from, to)
        })
    }
}
