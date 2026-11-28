//! Read-only CXX queries bound to the historical or production consensus owner.

mod blocks;
mod final_chain;

use crate::ffi::{rustaxa_ffi, BridgeConsensusApplication, BridgeConsensusQueryApi};
use anyhow::Result;

fn query_number_lookup_to_ffi(
    lookup: rustaxa_consensus::QueryNumberLookup,
) -> rustaxa_ffi::FinalChainBlockNumberLookup {
    rustaxa_ffi::FinalChainBlockNumberLookup {
        found: lookup.found,
        value: lookup.value,
    }
}

fn query_hash_lookup_to_ffi(lookup: rustaxa_consensus::QueryHashLookup) -> rustaxa_ffi::HashLookup {
    rustaxa_ffi::HashLookup {
        found: lookup.found,
        hash: lookup.hash,
    }
}

fn period_lambda_to_ffi(lambda: rustaxa_consensus::QueryPeriodLambda) -> rustaxa_ffi::PeriodLambda {
    rustaxa_ffi::PeriodLambda {
        found: lambda.found,
        value: lambda.value,
    }
}

fn chain_stats_view_to_ffi(view: rustaxa_consensus::ChainStatsView) -> rustaxa_ffi::ChainStatsView {
    rustaxa_ffi::ChainStatsView {
        pbft_period: view.pbft_period,
        non_empty_pbft_periods: view.non_empty_pbft_periods,
        dag_blocks_count: view.dag_blocks_count,
        transactions_count: view.transactions_count,
        dag_blocks_executed: view.dag_blocks_executed,
        transactions_executed: view.transactions_executed,
    }
}

fn consensus_status_view_to_ffi(
    view: rustaxa_consensus::ConsensusStatusView,
) -> rustaxa_ffi::ConsensusStatusView {
    rustaxa_ffi::ConsensusStatusView {
        final_block_number: view.final_block_number,
        latest_dag_level: view.latest_dag_level,
        latest_dag_period_found: view.latest_dag_period_found,
        latest_dag_period: view.latest_dag_period,
    }
}

fn live_dag_status_view_to_ffi(
    status: rustaxa_consensus::DagRuntimeStatus,
) -> rustaxa_ffi::LiveDagStatusView {
    rustaxa_ffi::LiveDagStatusView {
        vertex_count: status.vertex_count,
        edge_count: status.edge_count,
        max_level: status.max_level,
        period: status.period,
        old_anchor: status.anchors.old.into(),
        current_anchor: status.anchors.current.into(),
        expiry_level: status.expiry_level,
        non_finalized_levels: status.non_finalized_levels,
        non_finalized_blocks: status.non_finalized_blocks,
    }
}

fn live_transaction_status_view_to_ffi(
    status: rustaxa_consensus::TransactionPoolStatus,
) -> rustaxa_ffi::LiveTransactionStatusView {
    rustaxa_ffi::LiveTransactionStatusView {
        transaction_count: status.transaction_count,
        queue_size: status.queue_size,
        non_finalized_size: status.non_finalized_size,
        gas_price_bid: status.gas_price_bid,
        transactions_dropped: status.transactions_dropped,
        non_proposable_over_limit: status.non_proposable_over_limit,
    }
}

fn pbft_sync_status_view_to_ffi(
    status: rustaxa_consensus::NetworkPbftSyncSnapshot,
) -> rustaxa_ffi::PbftSyncStatusView {
    rustaxa_ffi::PbftSyncStatusView {
        active: status.active,
        deep_syncing: status.deep_syncing,
        generation: status.generation,
        has_peer: status.has_peer,
        peer_id: status.peer_id,
        has_last_peer: status.has_last_peer,
        last_peer_id: status.last_peer_id,
        target_chain_size: status.target_chain_size,
        current_period: status.current_period,
        request_period: status.request_period,
        started_at_ms: status.started_at_ms,
        last_activity_ms: status.last_activity_ms,
        elapsed_ms: status.elapsed_ms,
        inactive_for_ms: status.inactive_for_ms,
        start_count: status.start_count,
        stop_count: status.stop_count,
        inactivity_count: status.inactivity_count,
        disconnect_count: status.disconnect_count,
        last_stop_reason: status.last_stop_reason,
    }
}

fn sortition_params_change_view_to_ffi(
    view: rustaxa_consensus::SortitionParamsChangeView,
) -> rustaxa_ffi::SortitionParamsChangeView {
    rustaxa_ffi::SortitionParamsChangeView {
        found: view.found,
        period: view.period,
        interval_efficiency: view.interval_efficiency,
        threshold_upper: view.threshold_upper,
        threshold_upper_min: view.threshold_upper_min,
    }
}

/// Creates a stateless public consensus query facade over application-owned storage.
pub fn create_consensus_query_api(
    runtime: &BridgeConsensusApplication,
) -> Box<BridgeConsensusQueryApi> {
    Box::new(BridgeConsensusQueryApi(match &runtime.0 {
        crate::dag_transaction_service::ApplicationBackend::Historical(owner) => {
            crate::ffi::QueryBackend::Historical(owner.consensus_query_api_for_bridge())
        }
        crate::dag_transaction_service::ApplicationBackend::Production(owner) => {
            crate::ffi::QueryBackend::Production(owner.query_client())
        }
    }))
}

impl BridgeConsensusQueryApi {
    /// Returns compact live DAG graph and non-finalized pressure facts.
    pub fn consensus_query_live_dag_status(&self) -> Result<rustaxa_ffi::LiveDagStatusView> {
        crate::ffi::dispatch_client!(self, QueryBackend, api, {
            api.dag_live_status().map(live_dag_status_view_to_ffi)
        })
    }

    /// Returns compact live transaction queue and pressure facts.
    pub fn consensus_query_live_transaction_status(
        &self,
    ) -> Result<rustaxa_ffi::LiveTransactionStatusView> {
        crate::ffi::dispatch_client!(self, QueryBackend, api, {
            api.transaction_pool_status()
                .map(live_transaction_status_view_to_ffi)
        })
    }

    /// Returns application-owned sync state; time derives elapsed fields only,
    /// and the query performs no timer, peer-selection, or lifecycle transition.
    pub fn consensus_query_pbft_sync_status(
        &self,
        now_ms: u64,
    ) -> Result<rustaxa_ffi::PbftSyncStatusView> {
        crate::ffi::dispatch_client!(self, QueryBackend, api, {
            api.pbft_sync_status(now_ms)
                .map(pbft_sync_status_view_to_ffi)
        })
    }

    /// Returns the live application-owned verified-vote count for public clients.
    pub fn consensus_query_verified_vote_count(&self) -> Result<u64> {
        crate::ffi::dispatch_client!(self, QueryBackend, api, { api.verified_vote_count() })
    }

    /// Resolves one public PBFT quorum through the application-owned PBFT and FinalChain siblings.
    ///
    /// `vote_type` uses the canonical legacy numeric vote-kind values. Invalid
    /// values fail at the boundary; valid requests retain the native planner's
    /// typed status and optional threshold fields.
    pub fn consensus_query_pbft_vote_threshold(
        &self,
        period: u64,
        vote_type: u8,
    ) -> Result<rustaxa_ffi::PbftTwoTPlusOneThresholdPlan> {
        crate::ffi::dispatch_client!(self, QueryBackend, api, {
            let plan = api.pbft_vote_threshold(
                period,
                rustaxa_consensus::verified_votes::PbftVoteType::try_from(vote_type)?,
            )?;
            Ok(rustaxa_ffi::PbftTwoTPlusOneThresholdPlan {
                status: plan.status.as_u8(),
                error_code: plan.error_code.to_owned(),
                has_threshold: plan.has_threshold,
                threshold: plan.threshold,
            })
        })
    }

    /// Returns durable finalized PBFT membership for transport readers.
    pub fn consensus_query_pbft_sync_block_exists(&self, block_hash: &[u8; 32]) -> Result<bool> {
        crate::ffi::dispatch_client!(self, QueryBackend, api, {
            api.pbft_sync_block_exists(*block_hash)
        })
    }

    /// Returns the canonical PBFT block hash for a finalized period.
    pub fn consensus_query_pbft_block_hash_by_period(
        &self,
        period: u64,
    ) -> Result<rustaxa_ffi::HashLookup> {
        crate::ffi::dispatch_client!(self, QueryBackend, api, {
            api.pbft_block_hash_by_period(period)
                .map(query_hash_lookup_to_ffi)
        })
    }

    /// Returns the exact persisted dynamic lambda for a finalized period.
    pub fn consensus_query_period_lambda_by_period(
        &self,
        period: u64,
    ) -> Result<rustaxa_ffi::PeriodLambda> {
        crate::ffi::dispatch_client!(self, QueryBackend, api, {
            api.period_lambda_by_period(period)
                .map(period_lambda_to_ffi)
        })
    }

    /// Returns the finalized proposal period mapped to a DAG level.
    pub fn consensus_query_proposal_period_for_dag_level(
        &self,
        level: u64,
    ) -> Result<rustaxa_ffi::FinalChainBlockNumberLookup> {
        crate::ffi::dispatch_client!(self, QueryBackend, api, {
            api.proposal_period_for_dag_level(level)
                .map(query_number_lookup_to_ffi)
        })
    }

    /// Returns live PBFT progress with persisted public chain statistics.
    pub fn consensus_query_chain_stats(&self) -> Result<rustaxa_ffi::ChainStatsView> {
        crate::ffi::dispatch_client!(self, QueryBackend, api, {
            api.chain_stats().map(chain_stats_view_to_ffi)
        })
    }

    /// Returns storage-backed finalized head and DAG index status facts.
    pub fn consensus_query_status(&self) -> Result<rustaxa_ffi::ConsensusStatusView> {
        crate::ffi::dispatch_client!(self, QueryBackend, api, {
            api.consensus_status().map(consensus_status_view_to_ffi)
        })
    }

    /// Returns the sortition params change active at or before a period.
    pub fn consensus_query_sortition_params_change_by_period(
        &self,
        period: u64,
    ) -> Result<rustaxa_ffi::SortitionParamsChangeView> {
        crate::ffi::dispatch_client!(self, QueryBackend, api, {
            api.sortition_params_change_by_period(period)
                .map(sortition_params_change_view_to_ffi)
        })
    }
}
