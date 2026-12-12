//! Reads live consensus status and finalized history through the production owner.
//! Account, storage and code queries select the committed head when the period
//! is omitted. Each call selects its own snapshot. A missing historical header
//! is an error, while a future period returns the default for the requested data.

use anyhow::{Result, bail, ensure};
use rustaxa_consensus::pbft::voting::PbftVoteType;
use rustaxa_consensus::*;
use rustaxa_types::DposValidatorStake;
use rustaxa_types::dashboard::{DetailRequest, DetailStatus};

use super::{ExecutionMetricsSnapshot, ProductionQueryClient, SigningFailureCounts};

impl ProductionQueryClient {
    /// Reads a bounded chain detail for the local dashboard.
    pub fn dashboard_detail(
        &self,
        request: DetailRequest,
    ) -> Result<(DetailStatus, serde_json::Value)> {
        self.owner.inner.application.query_dashboard_detail(request)
    }

    /// Replays one canonical finalized transaction for the local dashboard.
    pub fn dashboard_replay(
        &self,
        key: rustaxa_types::dashboard_replay::ReplayKey,
        kind: rustaxa_types::dashboard_replay::ReplayKind,
        keep_running: &(dyn Fn() -> bool + Sync),
    ) -> Result<(
        rustaxa_types::dashboard_replay::ReplayStatus,
        serde_json::Value,
    )> {
        let input = self
            .owner
            .inner
            .application
            .prepare_dashboard_replay(key, keep_running)?;
        match input {
            Ok(input) => crate::production_dag_gas::dashboard_replay(input, kind, keep_running),
            Err(status) => Ok((status, serde_json::Value::Null)),
        }
    }

    /// Reads process-lifetime execution and storage metrics when enabled.
    pub fn execution_metrics(&self) -> Option<ExecutionMetricsSnapshot> {
        self.owner
            .inner
            .metrics
            .as_ref()
            .map(|metrics| metrics.snapshot())
    }

    /// Enables vote admission, signing failure, and DAG proposal metrics.
    pub fn enable_consensus_metrics(&self) {
        self.owner.inner.application.enable_validator_vote_metrics();
        self.owner.inner.application.enable_dag_proposal_metrics();
        self.owner.inner.signing_metrics.enable();
    }

    /// Returns counts from the local vote admission owner.
    pub fn validator_vote_counts(&self) -> rustaxa_consensus::ValidatorVoteCounts {
        self.owner.inner.application.validator_vote_counts()
    }

    /// Reads current round quorum inputs from the consensus owner.
    pub fn validator_round_status(&self) -> Result<ValidatorRoundStatus> {
        self.owner.inner.application.validator_round_status()
    }

    /// Returns bounded local voting decisions and transport handoffs.
    pub fn validator_vote_outcomes(&self) -> ValidatorVoteOutcomes {
        self.owner.inner.application.validator_vote_outcomes()
    }

    /// Returns the latest confirmed local vote admission.
    pub fn validator_participation(&self) -> ValidatorParticipationStatus {
        self.owner.inner.application.validator_participation()
    }

    /// Returns local signing failures by operation.
    pub fn signing_failures(&self) -> SigningFailureCounts {
        self.owner.inner.signing_metrics.snapshot()
    }

    pub fn consensus_vote_status(&self) -> Result<rustaxa_consensus::ConsensusVoteStatus> {
        self.owner.inner.application.consensus_vote_status()
    }

    pub fn consensus_live_status(&self) -> Result<rustaxa_consensus::ConsensusLiveStatus> {
        self.owner.inner.application.consensus_live_status()
    }
}

impl ProductionQueryClient {
    /// Returns `None` for an absent account, a tombstone or a future period.
    pub fn finalized_account(
        &self,
        period: Option<u64>,
        address: [u8; 20],
    ) -> Result<Option<rustaxa_types::concrete_state::ConcreteAccount>> {
        use rustaxa_types::concrete_state::ConcreteRead;
        Ok(self
            .owner
            .inner
            .application
            .with_finalized_state(period, |state, identity| {
                Ok(match state.account_at(identity, address)? {
                    ConcreteRead::Present(record) => Some(record.account),
                    ConcreteRead::Absent | ConcreteRead::Tombstone => None,
                })
            })?
            .flatten())
    }

    /// Left-pads the storage value to 32 bytes. A missing path or a future
    /// period returns zero. Values longer than one word are errors.
    pub fn finalized_storage(
        &self,
        period: Option<u64>,
        address: [u8; 20],
        key: [u8; 32],
    ) -> Result<[u8; 32]> {
        use rustaxa_storage::ConcreteStoragePath;
        use rustaxa_types::concrete_state::ConcreteStorageKey;
        Ok(self
            .owner
            .inner
            .application
            .with_finalized_state(period, |state, identity| {
                let mut word = [0; 32];
                if let ConcreteStoragePath::Member(bytes) =
                    state.verify_storage_path_at(identity, address, ConcreteStorageKey(key))?
                {
                    ensure!(
                        bytes.len() <= word.len(),
                        "PRODUCTION_QUERY_STORAGE_EXCEEDS_WORD"
                    );
                    word[32 - bytes.len()..].copy_from_slice(&bytes);
                }
                Ok(word)
            })?
            .unwrap_or_default())
    }

    /// Returns empty bytes for a future period, a missing account or an account
    /// without code. If the account declares code, the stored size must match.
    pub fn finalized_code(&self, period: Option<u64>, address: [u8; 20]) -> Result<Vec<u8>> {
        use rustaxa_types::concrete_state::ConcreteRead;
        Ok(self
            .owner
            .inner
            .application
            .with_finalized_state(period, |state, identity| {
                let ConcreteRead::Present(record) = state.account_at(identity, address)? else {
                    return Ok(Vec::new());
                };
                if record.account.code_size == 0 {
                    return Ok(Vec::new());
                }
                let hash = record
                    .account
                    .code_hash
                    .ok_or_else(|| anyhow::anyhow!("PRODUCTION_QUERY_CODE_HASH_MISSING"))?;
                let ConcreteRead::Present(bytes) = state.code_at(identity, hash)? else {
                    bail!("PRODUCTION_QUERY_CODE_MISSING");
                };
                ensure!(
                    u64::try_from(bytes.len())? == record.account.code_size,
                    "PRODUCTION_QUERY_CODE_SIZE_MISMATCH"
                );
                Ok(bytes)
            })?
            .unwrap_or_default())
    }

    pub fn dag_live_status(&self) -> Result<DagRuntimeStatus> {
        self.owner.inner.application.query_dag_live_status()
    }
    pub fn dag_metrics(&self) -> Result<DagMetricsSnapshot> {
        self.owner.inner.application.query_dag_metrics()
    }
    pub fn dag_live_non_finalized_index(&self) -> Result<DagNonFinalizedIndex> {
        self.owner
            .inner
            .application
            .query_dag_live_non_finalized_index()
    }
    pub fn transaction_pool_status(&self) -> Result<TransactionPoolStatus> {
        self.owner.inner.application.query_transaction_pool_status()
    }
    pub fn pbft_sync_status(&self, now_ms: u64) -> Result<NetworkPbftSyncSnapshot> {
        self.owner.inner.application.query_pbft_sync_status(now_ms)
    }
    pub fn live_transaction_is_known(&self, hash: [u8; 32]) -> Result<bool> {
        self.owner
            .inner
            .application
            .query_live_transaction_is_known(hash)
    }
    pub fn verified_vote_count(&self) -> Result<u64> {
        self.owner.inner.application.query_verified_vote_count()
    }
    pub fn pbft_vote_threshold(
        &self,
        period: u64,
        vote_type: PbftVoteType,
    ) -> Result<rustaxa_consensus::pbft_thresholds::PbftTwoTPlusOneThresholdPlan> {
        self.owner
            .inner
            .application
            .query_pbft_vote_threshold(period, vote_type)
    }
    pub fn pbft_progress(&self) -> Result<PbftProgressView> {
        self.owner.inner.application.query_pbft_progress()
    }
    pub fn pbft_block_hash_by_period(&self, period: u64) -> Result<QueryHashLookup> {
        self.owner
            .inner
            .application
            .query_pbft_block_hash_by_period(period)
    }
    pub fn pbft_schedule_block_by_period(&self, period: u64) -> Result<PbftScheduleBlockView> {
        self.owner
            .inner
            .application
            .query_pbft_schedule_block_by_period(period)
    }
    pub fn pbft_node_version_by_period(&self, period: u64) -> Result<PbftNodeVersionView> {
        self.owner
            .inner
            .application
            .query_pbft_node_version_by_period(period)
    }
    /// Reads the cert votes for the preceding PBFT block from this period.
    pub fn pbft_previous_block_cert_votes_by_period(
        &self,
        period: u64,
    ) -> Result<PbftPeriodCertVotesView> {
        self.owner
            .inner
            .application
            .query_pbft_previous_block_cert_votes_by_period(period)
    }
    pub fn final_chain_block_by_number(&self, number: u64) -> Result<FinalChainBlockView> {
        self.owner
            .inner
            .application
            .query_final_chain_block_by_number(number)
    }
    pub fn final_chain_block_number_by_hash(
        &self,
        block_hash: [u8; 32],
    ) -> Result<QueryNumberLookup> {
        self.owner
            .inner
            .application
            .query_final_chain_block_number_by_hash(block_hash)
    }
    pub fn final_chain_last_block_number(&self) -> Result<u64> {
        self.owner
            .inner
            .application
            .query_final_chain_last_block_number()
    }
    pub fn final_chain_dpos_eligible_vote_count(
        &self,
        block_number: u64,
        address: [u8; 20],
    ) -> Result<u64> {
        self.owner
            .inner
            .application
            .query_final_chain_dpos_eligible_vote_count(block_number, address)
    }
    pub fn final_chain_dpos_eligible_total_vote_count(&self, block_number: u64) -> Result<u64> {
        self.owner
            .inner
            .application
            .query_final_chain_dpos_eligible_total_vote_count(block_number)
    }
    pub fn final_chain_dpos_validators_total_stakes(
        &self,
        block_number: u64,
    ) -> Result<Vec<DposValidatorStake>> {
        self.owner
            .inner
            .application
            .query_final_chain_dpos_validators_total_stakes(block_number)
    }
    pub fn final_chain_dpos_total_amount_delegated(&self, block_number: u64) -> Result<Vec<u8>> {
        self.owner
            .inner
            .application
            .query_final_chain_dpos_total_amount_delegated(block_number)
    }
    pub fn final_chain_dpos_yield(&self, block_number: u64) -> Result<u64> {
        self.owner
            .inner
            .application
            .query_final_chain_dpos_yield(block_number)
    }
    pub fn final_chain_dpos_total_supply(&self, block_number: u64) -> Result<Vec<u8>> {
        self.owner
            .inner
            .application
            .query_final_chain_dpos_total_supply(block_number)
    }
    /// Simulates the request at its selected block without publishing state changes.
    pub fn final_chain_native_call(
        &self,
        request: rustaxa_consensus::FinalChainCallRequest,
    ) -> Result<rustaxa_types::FinalChainCallOutcome> {
        self.owner
            .inner
            .application
            .with_finalized_execution_state(request.block_number, |state| {
                crate::production_dag_gas::call(state, request)
            })
    }
    /// Replays the transaction prefix before tracing the targets. The RLP request
    /// selects the debug format with two fields or OpenEthereum with a third options field.
    pub fn final_chain_structured_trace(&self, period: u64, request_rlp: &[u8]) -> Result<Vec<u8>> {
        self.owner
            .inner
            .application
            .with_finalized_execution_state(period.into(), |state| {
                crate::production_dag_gas::trace(state, request_rlp)
            })
    }

    pub fn period_lambda_by_period(&self, period: u64) -> Result<QueryPeriodLambda> {
        self.owner
            .inner
            .application
            .query_period_lambda_by_period(period)
    }
    pub fn proposal_period_for_dag_level(&self, level: u64) -> Result<QueryNumberLookup> {
        self.owner
            .inner
            .application
            .query_proposal_period_for_dag_level(level)
    }
    pub fn chain_stats(&self) -> Result<ChainStatsView> {
        self.owner.inner.application.query_chain_stats()
    }
    pub fn consensus_status(&self) -> Result<ConsensusStatusView> {
        self.owner.inner.application.query_consensus_status()
    }
    pub fn sortition_params_change_by_period(
        &self,
        period: u64,
    ) -> Result<SortitionParamsChangeView> {
        self.owner
            .inner
            .application
            .query_sortition_params_change_by_period(period)
    }
    pub fn final_chain_blocks_with_bloom(
        &self,
        bloom: [u8; 256],
        from: u64,
        to: u64,
    ) -> Result<Vec<u64>> {
        self.owner
            .inner
            .application
            .query_final_chain_blocks_with_bloom(bloom, from, to)
    }
    pub fn pillar_block_data_by_period(
        &self,
        period: u64,
    ) -> Result<Option<rustaxa_types::PillarBlockData>> {
        self.owner
            .inner
            .application
            .query_pillar_block_data_by_period(period)
    }
    pub fn dag_block_by_hash(&self, hash: [u8; 32]) -> Result<DagBlockView> {
        self.owner.inner.application.query_dag_block_by_hash(hash)
    }
    pub fn dag_blocks_by_level(
        &self,
        level: u64,
        number_of_levels: u32,
    ) -> Result<Vec<DagBlockView>> {
        self.owner
            .inner
            .application
            .query_dag_blocks_by_level(level, number_of_levels)
    }
    pub fn finalized_dag_blocks_by_period(&self, period: u64) -> Result<Vec<DagBlockView>> {
        self.owner
            .inner
            .application
            .query_finalized_dag_blocks_by_period(period)
    }
    /// Reads at most `limit` DAG blocks from one period. A missing period row is an error.
    pub fn finalized_dag_block_window(
        &self,
        period: u64,
        limit: usize,
    ) -> Result<(Vec<DagBlockView>, usize)> {
        self.owner
            .inner
            .application
            .query_finalized_dag_block_window(period, limit)
    }

    pub fn transaction_by_hash(&self, hash: [u8; 32]) -> Result<TransactionView> {
        self.owner.inner.application.query_transaction_by_hash(hash)
    }
    pub fn transaction_by_block_number_and_index(
        &self,
        block_number: u64,
        transaction_index: u64,
    ) -> Result<TransactionView> {
        self.owner
            .inner
            .application
            .query_transaction_by_block_number_and_index(block_number, transaction_index)
    }
    /// Lists canonical transactions in finalized block order. Unknown blocks yield an empty list.
    pub fn transactions_by_block_number(&self, number: u64) -> Result<Vec<TransactionView>> {
        self.owner
            .inner
            .application
            .query_transactions_by_block_number(number)
    }
    /// Lists verified transaction hashes in finalized block order. Unknown blocks yield an empty list.
    pub fn transaction_hashes_by_block_number(&self, number: u64) -> Result<Vec<[u8; 32]>> {
        self.owner
            .inner
            .application
            .query_transaction_hashes_by_block_number(number)
    }
    pub fn transaction_by_block_hash_and_index(
        &self,
        block_hash: [u8; 32],
        transaction_index: u64,
    ) -> Result<TransactionView> {
        self.owner
            .inner
            .application
            .query_transaction_by_block_hash_and_index(block_hash, transaction_index)
    }
    pub fn transaction_count_by_block_number(&self, block_number: u64) -> Result<u64> {
        self.owner
            .inner
            .application
            .query_transaction_count_by_block_number(block_number)
    }
    pub fn transaction_count_by_block_hash(&self, block_hash: [u8; 32]) -> Result<u64> {
        self.owner
            .inner
            .application
            .query_transaction_count_by_block_hash(block_hash)
    }
    pub fn transaction_receipt_by_hash(&self, hash: [u8; 32]) -> Result<TransactionReceiptView> {
        self.owner
            .inner
            .application
            .query_transaction_receipt_by_hash(hash)
    }
    pub fn transaction_receipts_by_block_number(
        &self,
        block_number: u64,
    ) -> Result<Vec<TransactionReceiptView>> {
        self.owner
            .inner
            .application
            .query_transaction_receipts_by_block_number(block_number)
    }
}
