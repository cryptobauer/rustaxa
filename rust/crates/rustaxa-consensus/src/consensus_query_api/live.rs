//! Reads live consensus status and stored control parameters.

use super::*;

impl ConsensusQueryApi {
    /// Returns a lock-coherent live DAG graph/head snapshot.
    ///
    /// Storage-only fixtures fail with a stable unavailable error. Production
    /// clients receive owned values and cannot access the graph or its mutex.
    pub fn dag_live_status(&self) -> Result<DagRuntimeStatus> {
        self.live_dag_transaction
            .as_ref()
            .context("CONSENSUS_QUERY_LIVE_DAG_UNAVAILABLE")?
            .dag_runtime_status()
    }

    /// Returns the complete live non-finalized DAG level index.
    pub fn dag_live_non_finalized_index(&self) -> Result<DagNonFinalizedIndex> {
        self.live_dag_transaction
            .as_ref()
            .context("CONSENSUS_QUERY_LIVE_DAG_UNAVAILABLE")?
            .dag_non_finalized_index()
    }

    /// Returns one lock-coherent public transaction-pool status snapshot.
    pub fn transaction_pool_status(&self) -> Result<TransactionPoolStatus> {
        self.live_dag_transaction
            .as_ref()
            .context("CONSENSUS_QUERY_LIVE_TRANSACTION_UNAVAILABLE")?
            .transaction_pool_status()
    }

    /// Returns a side-effect-free snapshot of the application-owned PBFT-sync lifecycle.
    ///
    /// `now_ms` must use the same monotonic clock domain as network lifecycle
    /// events. It is used only to derive elapsed durations; queries never
    /// expire, stop, or otherwise mutate a sync session. Storage-only fixtures
    /// fail with a stable unavailable error.
    pub fn pbft_sync_status(&self, now_ms: u64) -> Result<NetworkPbftSyncSnapshot> {
        self.live_pbft
            .as_ref()
            .context("CONSENSUS_QUERY_LIVE_NETWORK_UNAVAILABLE")?
            .network_service()
            .pbft_sync_status(now_ms)
    }

    /// Returns whether native live queue/sidecar state knows a transaction.
    pub fn live_transaction_is_known(&self, hash: [u8; 32]) -> Result<bool> {
        self.live_dag_transaction
            .as_ref()
            .context("CONSENSUS_QUERY_LIVE_TRANSACTION_UNAVAILABLE")?
            .transaction_is_known(hash)
    }

    /// Returns the number of votes in the live application-owned verified-vote index.
    ///
    /// Storage-only fixtures have no live vote owner and return
    /// `CONSENSUS_QUERY_LIVE_PBFT_UNAVAILABLE`. The count is sampled under the
    /// native verified-vote lock and never exposes the mutable index.
    pub fn verified_vote_count(&self) -> Result<u64> {
        self.live_pbft
            .as_ref()
            .context("CONSENSUS_QUERY_LIVE_PBFT_UNAVAILABLE")?
            .verified_votes_size()
    }

    /// Resolves the live PBFT quorum threshold for one period and vote kind.
    ///
    /// The query composes the application-owned PBFT and FinalChain siblings,
    /// including the native threshold cache and exact DPoS lookup. Unsupported
    /// vote kinds, future DPoS state, and infrastructure failures remain typed
    /// planner statuses rather than being converted to a misleading quorum.
    pub fn pbft_vote_threshold(
        &self,
        period: u64,
        vote_type: PbftVoteType,
    ) -> Result<crate::pbft_thresholds::PbftTwoTPlusOneThresholdPlan> {
        let pbft = self
            .live_pbft
            .as_ref()
            .context("CONSENSUS_QUERY_LIVE_PBFT_UNAVAILABLE")?;
        let final_chain = self
            .live_final_chain
            .as_ref()
            .context("CONSENSUS_QUERY_LIVE_FINAL_CHAIN_UNAVAILABLE")?;
        pbft.public_vote_threshold(final_chain.as_ref(), period, vote_type)
    }

    /// Returns the current application-owned PBFT chain head.
    ///
    /// Storage-only query fixtures do not have a live PBFT owner and receive a
    /// stable error. Production query clients are always constructed by the
    /// application root and therefore observe the same head as consensus tasks.
    pub fn pbft_progress(&self) -> Result<PbftProgressView> {
        let head = self
            .live_pbft
            .as_ref()
            .map(|pbft| pbft.pbft_chain_head())
            .context("CONSENSUS_QUERY_LIVE_PBFT_UNAVAILABLE")?;
        Ok(PbftProgressView {
            finalized_period: head.size,
            non_empty_finalized_periods: head.non_empty_size,
        })
    }

    /// Returns whether a finalized PBFT block hash has a durable period index.
    pub fn pbft_sync_block_exists(&self, block_hash: [u8; 32]) -> Result<bool> {
        crate::pbft_chain::pbft_block_exists_in_storage(&self.storage, H256::from(block_hash))
    }

    /// Returns the exact persisted dynamic lambda for a finalized period.
    ///
    /// This is the public-query route for `taraxa_getPeriodLambda`. It
    /// intentionally does not use closest-prior fallback because that RPC has
    /// historically reported only rows explicitly saved for the requested
    /// period.
    pub fn period_lambda_by_period(&self, period: u64) -> Result<QueryPeriodLambda> {
        Ok(
            match self.storage.metadata().period_lambda(period, false)? {
                Some(value) => QueryPeriodLambda { found: true, value },
                None => QueryPeriodLambda::default(),
            },
        )
    }

    /// Returns the finalized proposal period mapped to a DAG level.
    ///
    /// This is the public-query route for light-node history cleanup. It reads
    /// the Rust DAG index directly and returns an optional scalar instead of
    /// exposing `DbStorage` or generic DAG storage queries to plugin code.
    pub fn proposal_period_for_dag_level(&self, level: u64) -> Result<QueryNumberLookup> {
        Ok(match self.storage.dag().proposal_period_at_level(level)? {
            Some(value) => QueryNumberLookup { found: true, value },
            None => QueryNumberLookup::default(),
        })
    }

    /// Returns the public chain statistics view.
    ///
    /// This query keeps `taraxa_getChainStats` behind the public read facade
    /// without injecting `FinalChain` or `DbStorage` into RPC code. Production
    /// clients sample both PBFT counters from one live application
    /// head. Storage-only fixtures retain the persisted finalized-period value.
    /// Executed DAG block and transaction counters come from Rust status fields.
    pub fn chain_stats(&self) -> Result<ChainStatsView> {
        let (pbft_period, non_empty_pbft_periods) = match &self.live_pbft {
            Some(_) => {
                let progress = self.pbft_progress()?;
                (
                    progress.finalized_period,
                    progress.non_empty_finalized_periods,
                )
            }
            None => {
                let period = self.final_chain_last_block_number()?;
                (period, period)
            }
        };
        Ok(ChainStatsView {
            pbft_period,
            non_empty_pbft_periods,
            dag_blocks_count: self
                .storage
                .metadata()
                .status_field(StatusField::DagBlkCount as u8)?,
            transactions_count: self
                .storage
                .metadata()
                .status_field(StatusField::TrxCount as u8)?,
            dag_blocks_executed: self
                .storage
                .metadata()
                .status_field(StatusField::ExecutedBlkCount as u8)?,
            transactions_executed: self
                .storage
                .metadata()
                .status_field(StatusField::ExecutedTrxCount as u8)?,
        })
    }

    /// Returns the storage-backed public consensus status view.
    ///
    /// This query is deliberately narrower than live node status: it exposes
    /// finalized head and DAG index facts that are already persisted in
    /// Rust-owned storage. Peer progress, active syncing state, mempool size,
    /// and other live network/manager facts remain outside this storage query
    /// facade until they have dedicated runtime DTOs.
    pub fn consensus_status(&self) -> Result<ConsensusStatusView> {
        let latest_dag_level = self.storage.dag().last_level()?;
        let latest_dag_period = self
            .storage
            .dag()
            .proposal_period_at_level(latest_dag_level)?;
        Ok(ConsensusStatusView {
            final_block_number: self.final_chain_last_block_number()?,
            latest_dag_level,
            latest_dag_period_found: latest_dag_period.is_some(),
            latest_dag_period: latest_dag_period.unwrap_or_default(),
        })
    }

    /// Returns the sortition params change active at or before `period`.
    ///
    /// This is the public-query route for the Test RPC `get_sortition_change`.
    /// It reads the Rust metadata repository directly and decodes the canonical
    /// C++-compatible sortition change payload rather than exposing `DbStorage`
    /// or the broader sortition manager to public RPC code.
    pub fn sortition_params_change_by_period(
        &self,
        period: u64,
    ) -> Result<SortitionParamsChangeView> {
        let Some(raw_change) = self
            .storage
            .metadata()
            .params_change_for_period_rlp(period)?
        else {
            return Ok(SortitionParamsChangeView::default());
        };
        let change = SortitionParamsChange::from_rlp_bytes(&raw_change)
            .context("CONSENSUS_QUERY_SORTITION_PARAMS_CHANGE_DECODE")?;
        Ok(SortitionParamsChangeView {
            found: true,
            period: change.period,
            interval_efficiency: change.interval_efficiency,
            threshold_upper: change.threshold_upper,
            threshold_upper_min: THRESHOLD_UPPER_MIN_VALUE,
        })
    }
}
