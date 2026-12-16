//! Read consensus data under the production application owner.
//! Separate queries can observe different published periods.

use super::*;
use crate::consensus_query_api::dashboard::{BalanceSide, balance_details};
use rustaxa_storage::StorageCoordinationError;
use rustaxa_types::concrete_state::{ConcreteRead, ConcreteReadError};
use rustaxa_types::dashboard::{DetailRequest, DetailStatus};
use rustaxa_types::validator_signals::rpc::RECEIPT_READ;
use std::sync::atomic::Ordering;

struct PreparationHeadReads<'a>(&'a BoundConsensusApplication);

impl Drop for PreparationHeadReads<'_> {
    fn drop(&mut self) {
        // Stop admitting readers before waiting for outstanding lookups.
        self.0.preparation_open.store(false, Ordering::Release);
        *self
            .0
            .preparing_thread
            .write()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }
}

impl BoundConsensusApplication {
    // Preparation holds the exclusive application read scope. Close shared
    // lookups before releasing that scope, including on early return.
    pub(super) fn share_preparation_head<'a>(
        &'a self,
        action: &'a BoundApplicationAction<'_>,
    ) -> Result<impl Drop + 'a> {
        action.validate(self)?;
        *self
            .preparing_thread
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(std::thread::current().id());
        self.preparation_open.store(true, Ordering::Release);
        Ok(PreparationHeadReads(self))
    }

    // Only use for primary store lookups that do not take application locks.
    // Keep the guard for the entire lookup, never while waiting for the owner.
    pub(super) fn preparation_reader(
        &self,
    ) -> Option<std::sync::RwLockReadGuard<'_, Option<std::thread::ThreadId>>> {
        if !self.preparation_open.load(Ordering::Acquire) {
            return None;
        }
        let reader = self.preparing_thread.try_read().ok()?;
        (self.preparation_open.load(Ordering::Acquire)
            && reader.is_some_and(|id| id != std::thread::current().id()))
        .then_some(reader)
    }

    #[doc(hidden)]
    pub fn query_dashboard_detail(
        &self,
        request: DetailRequest,
    ) -> Result<(DetailStatus, serde_json::Value)> {
        let guard = match self.source.owner.try_read(Duration::ZERO) {
            Err(StorageCoordinationError::ReadUnavailable) => {
                return Ok((DetailStatus::Busy, serde_json::Value::Null));
            }
            reserved => reserved?,
        };
        let action = self.source.bind_read(guard)?;
        let committed = read_committed_identity(&self.core.storage)?;
        let published = committed.period.as_u64();
        let DetailRequest::Balance { period, address } = request else {
            //  Use the captured head as the upper bound for published rows.
            //  Balance reads also need a concrete state checkpoint under this guard.
            drop(action);
            return self.query.dashboard_detail(request, published);
        };
        if period > published {
            return Ok((DetailStatus::Pending, serde_json::Value::Null));
        }
        let before = match period.checked_sub(1) {
            Some(previous) => self.dashboard_balance_at(&action, committed, previous, address)?,
            None => BalanceSide::Unavailable,
        };
        let after = self.dashboard_balance_at(&action, committed, period, address)?;
        drop(action);
        Ok(balance_details(period, address, before, after))
    }

    fn dashboard_balance_at(
        &self,
        action: &BoundApplicationAction<'_>,
        committed: ConcreteStateIdentity,
        period: u64,
        address: [u8; 20],
    ) -> Result<BalanceSide> {
        let requested = if period == committed.period.as_u64() {
            committed
        } else {
            let Some(bytes) = self.core.storage.final_chain().block_header_raw(period)? else {
                return Ok(BalanceSide::Unavailable);
            };
            let header = StoredFinalChainBlockHeader::try_from(StoredBlockHeaderRlp::new(&bytes))?;
            ConcreteStateIdentity {
                period: period.into(),
                state_root: header.state_root.0,
            }
        };
        let read = self.source.concrete_state.with_checkpoint(
            &action.guard,
            committed,
            requested,
            |checkpoint| Ok(checkpoint.account_at(requested, address)?),
        );
        match read {
            Ok(ConcreteRead::Present(record)) => {
                Ok(BalanceSide::Present(record.account.balance.value().clone()))
            }
            Ok(ConcreteRead::Absent | ConcreteRead::Tombstone) => Ok(BalanceSide::Absent),
            Err(error)
                if matches!(
                    error.downcast_ref::<ConcreteReadError>(),
                    Some(ConcreteReadError::Pruned(_) | ConcreteReadError::HistoryUnavailable(_))
                ) =>
            {
                Ok(BalanceSide::Unavailable)
            }
            Err(error) => Err(error),
        }
    }

    #[doc(hidden)]
    pub fn query_dag_live_status(&self) -> Result<DagRuntimeStatus> {
        let _action = self.source.read()?;
        self.query.dag_live_status()
    }
    #[doc(hidden)]
    pub fn query_dag_live_non_finalized_index(&self) -> Result<DagNonFinalizedIndex> {
        let _action = self.source.read()?;
        self.query.dag_live_non_finalized_index()
    }
    #[doc(hidden)]
    pub fn query_transaction_pool_status(&self) -> Result<TransactionPoolStatus> {
        let _action = self.source.read()?;
        self.query.transaction_pool_status()
    }
    #[doc(hidden)]
    pub fn query_pbft_sync_status(&self, now_ms: u64) -> Result<NetworkPbftSyncSnapshot> {
        let _action = self.source.read()?;
        self.query.pbft_sync_status(now_ms)
    }
    #[doc(hidden)]
    pub fn query_live_transaction_is_known(&self, hash: [u8; 32]) -> Result<bool> {
        let _action = self.source.read()?;
        self.query.live_transaction_is_known(hash)
    }
    #[doc(hidden)]
    pub fn query_verified_vote_count(&self) -> Result<u64> {
        let _action = self.source.read()?;
        self.query.verified_vote_count()
    }
    #[doc(hidden)]
    pub fn query_pbft_vote_threshold(
        &self,
        period: u64,
        vote_type: PbftVoteType,
    ) -> Result<crate::pbft_thresholds::PbftTwoTPlusOneThresholdPlan> {
        let _action = self.source.read()?;
        self.query.pbft_vote_threshold(period, vote_type)
    }
    #[doc(hidden)]
    pub fn query_pbft_progress(&self) -> Result<PbftProgressView> {
        let _action = self.source.read()?;
        self.query.pbft_progress()
    }
    #[doc(hidden)]
    pub fn query_pbft_block_hash_by_period(&self, period: u64) -> Result<QueryHashLookup> {
        let _action = self.source.read()?;
        self.query.pbft_block_hash_by_period(period)
    }
    #[doc(hidden)]
    pub fn query_pbft_schedule_block_by_period(
        &self,
        period: u64,
    ) -> Result<PbftScheduleBlockView> {
        let _action = self.source.read()?;
        self.query.pbft_schedule_block_by_period(period)
    }
    #[doc(hidden)]
    pub fn query_pbft_node_version_by_period(&self, period: u64) -> Result<PbftNodeVersionView> {
        let _action = self.source.read()?;
        self.query.pbft_node_version_by_period(period)
    }
    #[doc(hidden)]
    pub fn query_pbft_previous_block_cert_votes_by_period(
        &self,
        period: u64,
    ) -> Result<PbftPeriodCertVotesView> {
        let _action = self.source.read()?;
        self.query.pbft_previous_block_cert_votes_by_period(period)
    }
    #[doc(hidden)]
    pub fn query_final_chain_block_by_number(&self, number: u64) -> Result<FinalChainBlockView> {
        let _action = self.source.read_class(GateClass::HistoricalBlock)?;
        self.query.final_chain_block_by_number(number)
    }
    #[doc(hidden)]
    pub fn query_final_chain_block_number_by_hash(
        &self,
        block_hash: [u8; 32],
    ) -> Result<QueryNumberLookup> {
        let _action = self.source.read_class(GateClass::HistoricalBlock)?;
        self.query.final_chain_block_number_by_hash(block_hash)
    }
    #[doc(hidden)]
    pub fn query_final_chain_last_block_number(&self) -> Result<u64> {
        if let Some(_guard) = self.preparation_reader() {
            return self.query.final_chain_last_block_number();
        }
        let _action = self.source.read_class(GateClass::FinalizedHead)?;
        self.query.final_chain_last_block_number()
    }
    #[doc(hidden)]
    pub fn query_final_chain_dpos_eligible_vote_count(
        &self,
        block_number: u64,
        address: [u8; 20],
    ) -> Result<u64> {
        let _action = self.source.mutation()?;
        self.query
            .final_chain_dpos_eligible_vote_count(block_number, address)
    }
    #[doc(hidden)]
    pub fn query_final_chain_dpos_eligible_total_vote_count(
        &self,
        block_number: u64,
    ) -> Result<u64> {
        let _action = self.source.mutation()?;
        self.query
            .final_chain_dpos_eligible_total_vote_count(block_number)
    }
    #[doc(hidden)]
    pub fn query_final_chain_dpos_validators_total_stakes(
        &self,
        block_number: u64,
    ) -> Result<Vec<DposValidatorStake>> {
        let _action = self.source.mutation()?;
        self.query
            .final_chain_dpos_validators_total_stakes(block_number)
    }
    #[doc(hidden)]
    pub fn query_final_chain_dpos_total_amount_delegated(
        &self,
        block_number: u64,
    ) -> Result<Vec<u8>> {
        let _action = self.source.mutation()?;
        self.query
            .final_chain_dpos_total_amount_delegated(block_number)
    }
    #[doc(hidden)]
    pub fn query_final_chain_dpos_yield(&self, block_number: u64) -> Result<u64> {
        let _action = self.source.mutation()?;
        self.query.final_chain_dpos_yield(block_number)
    }
    #[doc(hidden)]
    pub fn query_final_chain_dpos_total_supply(&self, block_number: u64) -> Result<Vec<u8>> {
        let _action = self.source.mutation()?;
        self.query.final_chain_dpos_total_supply(block_number)
    }
    #[doc(hidden)]
    pub fn query_period_lambda_by_period(&self, period: u64) -> Result<QueryPeriodLambda> {
        let _action = self.source.read()?;
        self.query.period_lambda_by_period(period)
    }
    #[doc(hidden)]
    pub fn query_proposal_period_for_dag_level(&self, level: u64) -> Result<QueryNumberLookup> {
        let _action = self.source.read()?;
        self.query.proposal_period_for_dag_level(level)
    }
    #[doc(hidden)]
    pub fn query_chain_stats(&self) -> Result<ChainStatsView> {
        let _action = self.source.read()?;
        self.query.chain_stats()
    }
    #[doc(hidden)]
    pub fn query_consensus_status(&self) -> Result<ConsensusStatusView> {
        let _action = self.source.read()?;
        self.query.consensus_status()
    }
    #[doc(hidden)]
    pub fn query_sortition_params_change_by_period(
        &self,
        period: u64,
    ) -> Result<SortitionParamsChangeView> {
        let _action = self.source.read()?;
        self.query.sortition_params_change_by_period(period)
    }
    #[doc(hidden)]
    pub fn query_final_chain_blocks_with_bloom(
        &self,
        bloom: [u8; 256],
        from: u64,
        to: u64,
    ) -> Result<Vec<u64>> {
        let _action = self.source.mutation()?;
        self.query.final_chain_blocks_with_bloom(bloom, from, to)
    }
    #[doc(hidden)]
    pub fn query_pillar_block_data_by_period(
        &self,
        period: u64,
    ) -> Result<Option<rustaxa_types::PillarBlockData>> {
        let _action = self.source.read()?;
        self.query.pillar_block_data_by_period(period)
    }
    #[doc(hidden)]
    pub fn query_dag_block_by_hash(&self, hash: [u8; 32]) -> Result<DagBlockView> {
        let _action = self.source.read()?;
        self.query.dag_block_by_hash(hash)
    }
    #[doc(hidden)]
    pub fn query_dag_blocks_by_level(
        &self,
        level: u64,
        number_of_levels: u32,
    ) -> Result<Vec<DagBlockView>> {
        let _action = self.source.read()?;
        self.query.dag_blocks_by_level(level, number_of_levels)
    }
    #[doc(hidden)]
    pub fn query_finalized_dag_blocks_by_period(&self, period: u64) -> Result<Vec<DagBlockView>> {
        let _action = self.source.read()?;
        self.query.finalized_dag_blocks_by_period(period)
    }
    /// Reads a bounded set of finalized DAG blocks from a single period.
    pub fn query_finalized_dag_block_window(
        &self,
        period: u64,
        limit: usize,
    ) -> Result<(Vec<DagBlockView>, usize)> {
        let bytes = {
            let _action = self.source.read()?;
            self.query.finalized_period_bytes(period)?
        };
        ensure!(
            !bytes.is_empty(),
            "FINALIZED_DAG_HISTORY_PERIOD_UNAVAILABLE"
        );
        crate::ConsensusQueryApi::decode_finalized_dag_block_window(&bytes, period, limit)
    }
    #[doc(hidden)]
    pub fn query_transaction_by_hash(&self, hash: [u8; 32]) -> Result<TransactionView> {
        if let Some(_guard) = self.preparation_reader() {
            return self.query.transaction_by_hash(hash);
        }
        let _action = self.source.read()?;
        self.query.transaction_by_hash(hash)
    }
    #[doc(hidden)]
    pub fn query_transaction_by_block_number_and_index(
        &self,
        block_number: u64,
        transaction_index: u64,
    ) -> Result<TransactionView> {
        let _action = self.source.read()?;
        self.query
            .transaction_by_block_number_and_index(block_number, transaction_index)
    }
    #[doc(hidden)]
    /// Lists canonical transactions in finalized block order. Unknown blocks yield an empty list.
    pub fn query_transactions_by_block_number(&self, number: u64) -> Result<Vec<TransactionView>> {
        let _action = self.source.read()?;
        self.query.transactions_by_block_number(number)
    }
    #[doc(hidden)]
    /// Lists verified transaction hashes in finalized block order. Unknown blocks yield an empty list.
    pub fn query_transaction_hashes_by_block_number(&self, number: u64) -> Result<Vec<[u8; 32]>> {
        let _action = self.source.read()?;
        self.query.transaction_hashes_by_block_number(number)
    }
    #[doc(hidden)]
    pub fn query_transaction_by_block_hash_and_index(
        &self,
        block_hash: [u8; 32],
        transaction_index: u64,
    ) -> Result<TransactionView> {
        let _action = self.source.read()?;
        self.query
            .transaction_by_block_hash_and_index(block_hash, transaction_index)
    }
    #[doc(hidden)]
    pub fn query_transaction_count_by_block_number(&self, block_number: u64) -> Result<u64> {
        let _action = self.source.read()?;
        self.query.transaction_count_by_block_number(block_number)
    }
    #[doc(hidden)]
    pub fn query_transaction_count_by_block_hash(&self, block_hash: [u8; 32]) -> Result<u64> {
        let _action = self.source.read()?;
        self.query.transaction_count_by_block_hash(block_hash)
    }
    #[doc(hidden)]
    pub fn query_transaction_receipt_by_hash(
        &self,
        hash: [u8; 32],
    ) -> Result<TransactionReceiptView> {
        if let Some(_guard) = self.preparation_reader() {
            let result = self.query.transaction_receipt_by_hash(hash);
            RECEIPT_READ.increment(usize::from(result.is_err()));
            return result;
        }
        self.query_receipt(|| self.query.transaction_receipt_by_hash(hash))
    }
    #[doc(hidden)]
    pub fn query_transaction_receipts_by_block_number(
        &self,
        block_number: u64,
    ) -> Result<Vec<TransactionReceiptView>> {
        self.query_receipt(|| {
            self.query
                .transaction_receipts_by_block_number(block_number)
        })
    }

    fn query_receipt<T>(&self, read: impl FnOnce() -> Result<T>) -> Result<T> {
        let result = (|| {
            let _action = self.source.read_class(GateClass::Receipt)?;
            read()
        })();
        RECEIPT_READ.increment(usize::from(result.is_err()));
        result
    }
}
