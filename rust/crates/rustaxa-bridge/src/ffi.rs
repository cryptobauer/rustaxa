//! Public query ABI and shared client dispatch. The generated header includes the application and network APIs.

pub use crate::dag_transaction_service::BridgeConsensusApplication;
use crate::query::create_consensus_query_api;
use rustaxa_consensus::ConsensusQueryApi;

macro_rules! dispatch_client {
    ($client:expr, $backend:ident, $api:ident, $body:block) => {
        match &($client).0 {
            crate::ffi::$backend::Historical($api) => $body,
            crate::ffi::$backend::Production($api) => $body,
        }
    };
}
pub(crate) use dispatch_client;

pub struct BridgeConsensusQueryApi(pub(crate) QueryBackend);

pub(crate) enum QueryBackend {
    Historical(ConsensusQueryApi),
    Production(rustaxa_execution::production_owner::ProductionQueryClient),
}

pub struct BridgeConsensusNetworkApi(pub(crate) NetworkBackend);

pub(crate) enum NetworkBackend {
    Historical(std::sync::Arc<rustaxa_consensus::ConsensusNetworkApi>),
    Production(rustaxa_execution::production_owner::ProductionNetworkClient),
}

pub mod rustaxa_ffi {
    pub use super::declarations::*;
    pub use crate::application_ffi::declarations::*;
    pub use crate::application_ffi::declarations::{
        DagHash, NetworkTransactionPacketRequest, PublicTransactionSubmissionReport,
        PublicTransactionSubmissionRequest,
    };
    pub use crate::network_ffi::declarations::*;
}

#[cxx::bridge(namespace = "rustaxa")]
pub mod declarations {
    unsafe extern "C++" {
        include!("rustaxa-bridge/src/application_ffi.rs.h");
        include!("rustaxa-bridge/src/network_ffi.rs.h");
        type BridgeConsensusApplication = crate::ffi::BridgeConsensusApplication;
        type DagHash = crate::application_ffi::declarations::DagHash;
    }

    struct PbftBlockExtraDataView {
        found: bool,
        major_version: u16,
        minor_version: u16,
        patch_version: u16,
        net_version: u16,
        node_implementation: String,
        has_pillar_block_hash: bool,
        pillar_block_hash: [u8; 32],
    }

    struct PbftScheduleBlockView {
        found: bool,
        prev_block_hash: [u8; 32],
        dag_block_hash_as_pivot: [u8; 32],
        order_hash: [u8; 32],
        final_chain_hash: [u8; 32],
        period: u64,
        timestamp: u64,
        block_hash: [u8; 32],
        signature: Vec<u8>,
        beneficiary: [u8; 20],
        reward_votes: Vec<DagHash>,
        has_extra_data: bool,
        extra_data: PbftBlockExtraDataView,
        dag_blocks_order: Vec<DagHash>,
    }

    struct PbftNodeVersionView {
        found: bool,
        beneficiary: [u8; 20],
        major_version: u16,
        minor_version: u16,
        patch_version: u16,
    }

    struct PbftCertVoteRlp {
        vote_rlp: Vec<u8>,
    }

    struct PbftPeriodCertVotesView {
        found: bool,
        period: u64,
        certified_period: u64,
        round: u64,
        step: u64,
        block_hash: [u8; 32],
        votes: Vec<PbftCertVoteRlp>,
    }

    /// Missing rows set `found` to false. Decode and backend errors propagate.
    struct HashLookup {
        found: bool,
        hash: [u8; 32],
    }

    struct PeriodLambda {
        found: bool,
        value: u32,
    }

    /// Live PBFT progress and stored statistics for `taraxa_getChainStats`.
    struct ChainStatsView {
        pbft_period: u64,
        non_empty_pbft_periods: u64,
        dag_blocks_count: u64,
        transactions_count: u64,
        dag_blocks_executed: u64,
        transactions_executed: u64,
    }

    struct ConsensusStatusView {
        final_block_number: u64,
        latest_dag_level: u64,
        latest_dag_period_found: bool,
        latest_dag_period: u64,
    }

    /// Read-only DAG status for public clients.
    struct LiveDagStatusView {
        vertex_count: u64,
        edge_count: u64,
        max_level: u64,
        period: u64,
        old_anchor: [u8; 32],
        current_anchor: [u8; 32],
        expiry_level: u64,
        non_finalized_levels: u64,
        non_finalized_blocks: u64,
    }

    struct LiveTransactionStatusView {
        transaction_count: u64,
        queue_size: u64,
        non_finalized_size: u64,
        gas_price_bid: [u8; 32],
        transactions_dropped: bool,
        non_proposable_over_limit: bool,
    }

    /// Elapsed times use the caller’s monotonic clock. Reading status does not advance the inactivity timer.
    struct PbftSyncStatusView {
        active: bool,
        deep_syncing: bool,
        generation: u64,
        has_peer: bool,
        peer_id: [u8; 64],
        has_last_peer: bool,
        last_peer_id: [u8; 64],
        target_chain_size: u64,
        current_period: u64,
        request_period: u64,
        started_at_ms: u64,
        last_activity_ms: u64,
        elapsed_ms: u64,
        inactive_for_ms: u64,
        start_count: u64,
        stop_count: u64,
        inactivity_count: u64,
        disconnect_count: u64,
        last_stop_reason: u8,
    }

    /// Public/query sortition params-change view for Test RPC compatibility.
    struct SortitionParamsChangeView {
        found: bool,
        period: u64,
        interval_efficiency: u16,
        threshold_upper: u16,
        threshold_upper_min: u16,
    }

    /// Public/query PBFT `2t+1` threshold lookup result.
    struct PbftTwoTPlusOneThresholdPlan {
        status: u8,
        error_code: String,
        has_threshold: bool,
        threshold: u64,
    }

    /// One signed validator vote-count change shared by pillar planning and query views.
    struct PillarValidatorVoteCountChange {
        address: [u8; 20],
        vote_count_change: i32,
    }

    /// Public/query JSON view for one compact pillar-vote signature.
    struct PillarBlockViewSignature {
        r: [u8; 32],
        vs: [u8; 32],
    }

    /// Public/query JSON view over stored pillar block data.
    struct PillarBlockDataView {
        found: bool,
        pbft_period: u64,
        state_root: [u8; 32],
        previous_pillar_block_hash: [u8; 32],
        bridge_root: [u8; 32],
        epoch: [u8; 32],
        validator_vote_count_changes: Vec<PillarValidatorVoteCountChange>,
        block_hash: [u8; 32],
        signatures: Vec<PillarBlockViewSignature>,
    }

    /// Finalized block fields and canonical header bytes for public queries.
    struct FinalChainBlockView {
        found: bool,
        number: u64,
        hash: [u8; 32],
        parent_hash: [u8; 32],
        author: [u8; 20],
        state_root: [u8; 32],
        transactions_root: [u8; 32],
        receipts_root: [u8; 32],
        log_bloom: Vec<u8>,
        gas_used: u64,
        total_reward: [u8; 32],
        header_rlp: Vec<u8>,
        stored_header_rlp: Vec<u8>,
        has_pbft_hash: bool,
        pbft_block_hash: [u8; 32],
    }

    enum FinalizedAccountField {
        Account,
        Storage,
        Code,
    }

    struct FinalizedBlockTarget {
        by_hash: bool,
        number: u64,
        hash: [u8; 32],
    }

    enum DposPeriodMetric {
        Delegated,
        Yield,
        Supply,
    }

    struct DposPeriodValue {
        number: u64,
        amount: Vec<u8>,
    }

    struct FinalizedAccountView {
        found: bool,
        nonce: Vec<u8>,
        balance: Vec<u8>,
        storage_root: [u8; 32],
        code_hash: [u8; 32],
        code_size: u64,
        storage_word: [u8; 32],
        code: Vec<u8>,
    }

    struct FinalChainBlockNumberLookup {
        found: bool,
        value: u64,
    }

    struct DposValidatorStake {
        address: [u8; 20],
        stake: Vec<u8>,
    }

    struct FinalChainNativeCall {
        block_number: u64,
        sender: [u8; 20],
        receiver_found: bool,
        receiver: [u8; 20],
        value: Vec<u8>,
        gas_price: Vec<u8>,
        gas_limit: u64,
        input: Vec<u8>,
    }

    struct FinalChainNativeCallLogTopic {
        topic: [u8; 32],
    }

    struct FinalChainNativeCallLog {
        address: [u8; 20],
        topics: Vec<FinalChainNativeCallLogTopic>,
        data: Vec<u8>,
    }

    struct FinalChainNativeCallOutcome {
        code_retval: Vec<u8>,
        logs: Vec<FinalChainNativeCallLog>,
        gas_used: u64,
        code_err: String,
        consensus_err: String,
    }

    struct DagBlockPublicView {
        found: bool,
        pivot: [u8; 32],
        level: u64,
        tips: Vec<DagHash>,
        transactions: Vec<DagHash>,
        trx_estimations: u64,
        signature: Vec<u8>,
        block_rlp: Vec<u8>,
        hash: [u8; 32],
        sender: [u8; 20],
        timestamp: u64,
        finalized_period_found: bool,
        finalized_period: u64,
        finalized_position: u32,
        has_vdf: bool,
        vdf_proof: Vec<u8>,
        vdf_sol1: Vec<u8>,
        vdf_sol2: Vec<u8>,
        vdf_difficulty: u16,
    }

    /// Public/query transaction payload view.
    struct TransactionPublicView {
        found: bool,
        hash: [u8; 32],
        source: u8,
        location_found: bool,
        block_number: u64,
        transaction_index: u32,
        is_system: bool,
        block_hash_found: bool,
        block_hash: [u8; 32],
        transaction_rlp: Vec<u8>,
    }

    /// Public/query transaction receipt payload view.
    struct TransactionReceiptPublicView {
        found: bool,
        transaction_hash: [u8; 32],
        transaction_source: u8,
        transaction_rlp: Vec<u8>,
        receipt_rlp: Vec<u8>,
        block_number: u64,
        transaction_index: u32,
        is_system: bool,
        block_hash_found: bool,
        block_hash: [u8; 32],
    }

    extern "Rust" {
        type BridgeConsensusQueryApi;

        pub fn create_consensus_query_api(
            runtime: &BridgeConsensusApplication,
        ) -> Box<BridgeConsensusQueryApi>;
        pub fn consensus_query_pbft_block_hash_by_period(
            self: &BridgeConsensusQueryApi,
            period: u64,
        ) -> Result<HashLookup>;
        pub fn consensus_query_pbft_sync_block_exists(
            self: &BridgeConsensusQueryApi,
            block_hash: &[u8; 32],
        ) -> Result<bool>;
        pub fn consensus_query_verified_vote_count(self: &BridgeConsensusQueryApi) -> Result<u64>;
        pub fn consensus_query_pbft_vote_threshold(
            self: &BridgeConsensusQueryApi,
            period: u64,
            vote_type: u8,
        ) -> Result<PbftTwoTPlusOneThresholdPlan>;
        pub fn consensus_query_finalized_account(
            self: &BridgeConsensusQueryApi,
            field: FinalizedAccountField,
            latest: bool,
            period: u64,
            address: &[u8; 20],
            storage_key: &[u8; 32],
        ) -> Result<FinalizedAccountView>;
        pub fn consensus_query_final_chain_block_by_number(
            self: &BridgeConsensusQueryApi,
            number: u64,
        ) -> Result<FinalChainBlockView>;
        pub fn consensus_query_final_chain_block_number_by_hash(
            self: &BridgeConsensusQueryApi,
            block_hash: &[u8; 32],
        ) -> Result<FinalChainBlockNumberLookup>;
        pub fn consensus_query_final_chain_last_block_number(
            self: &BridgeConsensusQueryApi,
        ) -> Result<u64>;
        pub fn consensus_query_final_chain_dpos_eligible_vote_count(
            self: &BridgeConsensusQueryApi,
            block_number: u64,
            address: &[u8; 20],
        ) -> Result<u64>;
        pub fn consensus_query_final_chain_dpos_eligible_total_vote_count(
            self: &BridgeConsensusQueryApi,
            block_number: u64,
        ) -> Result<u64>;
        pub fn consensus_query_final_chain_dpos_validators_total_stakes(
            self: &BridgeConsensusQueryApi,
            block_number: u64,
        ) -> Result<Vec<DposValidatorStake>>;
        pub fn consensus_query_final_chain_dpos_period_value(
            self: &BridgeConsensusQueryApi,
            block_number: u64,
            metric: DposPeriodMetric,
        ) -> Result<DposPeriodValue>;
        pub fn consensus_query_final_chain_native_call(
            self: &BridgeConsensusQueryApi,
            request: FinalChainNativeCall,
            trace_request_rlp: &[u8],
        ) -> Result<FinalChainNativeCallOutcome>;
        pub fn consensus_query_period_lambda_by_period(
            self: &BridgeConsensusQueryApi,
            period: u64,
        ) -> Result<PeriodLambda>;
        pub fn consensus_query_proposal_period_for_dag_level(
            self: &BridgeConsensusQueryApi,
            level: u64,
        ) -> Result<FinalChainBlockNumberLookup>;
        pub fn consensus_query_chain_stats(
            self: &BridgeConsensusQueryApi,
        ) -> Result<ChainStatsView>;
        pub fn consensus_query_status(
            self: &BridgeConsensusQueryApi,
        ) -> Result<ConsensusStatusView>;
        pub fn consensus_query_live_dag_status(
            self: &BridgeConsensusQueryApi,
        ) -> Result<LiveDagStatusView>;
        pub fn consensus_query_live_transaction_status(
            self: &BridgeConsensusQueryApi,
        ) -> Result<LiveTransactionStatusView>;
        pub fn consensus_query_pbft_sync_status(
            self: &BridgeConsensusQueryApi,
            now_ms: u64,
        ) -> Result<PbftSyncStatusView>;
        pub fn consensus_query_sortition_params_change_by_period(
            self: &BridgeConsensusQueryApi,
            period: u64,
        ) -> Result<SortitionParamsChangeView>;
        pub fn consensus_query_final_chain_blocks_with_bloom(
            self: &BridgeConsensusQueryApi,
            bloom: &[u8; 256],
            from: u64,
            to: u64,
        ) -> Result<Vec<u64>>;
        pub fn consensus_query_pbft_schedule_block_by_period(
            self: &BridgeConsensusQueryApi,
            period: u64,
        ) -> Result<PbftScheduleBlockView>;
        pub fn consensus_query_pbft_node_version_by_period(
            self: &BridgeConsensusQueryApi,
            period: u64,
        ) -> Result<PbftNodeVersionView>;
        pub fn consensus_query_pbft_previous_block_cert_votes_by_period(
            self: &BridgeConsensusQueryApi,
            period: u64,
        ) -> Result<PbftPeriodCertVotesView>;
        pub fn consensus_query_pillar_block_data_by_period(
            self: &BridgeConsensusQueryApi,
            period: u64,
        ) -> Result<PillarBlockDataView>;
        pub fn consensus_query_dag_block_by_hash(
            self: &BridgeConsensusQueryApi,
            hash: &[u8; 32],
        ) -> Result<DagBlockPublicView>;
        pub fn consensus_query_dag_blocks_by_level(
            self: &BridgeConsensusQueryApi,
            level: u64,
            number_of_levels: u32,
        ) -> Result<Vec<DagBlockPublicView>>;
        pub fn consensus_query_finalized_dag_blocks_by_period(
            self: &BridgeConsensusQueryApi,
            period: u64,
        ) -> Result<Vec<DagBlockPublicView>>;
        pub fn consensus_query_transaction_by_hash(
            self: &BridgeConsensusQueryApi,
            hash: &[u8; 32],
        ) -> Result<TransactionPublicView>;
        pub fn consensus_query_transaction_by_block_and_index(
            self: &BridgeConsensusQueryApi,
            block: FinalizedBlockTarget,
            transaction_index: u64,
        ) -> Result<TransactionPublicView>;
        pub fn consensus_query_transaction_count_by_block(
            self: &BridgeConsensusQueryApi,
            block: FinalizedBlockTarget,
        ) -> Result<u64>;
        pub fn consensus_query_transaction_receipt_by_hash(
            self: &BridgeConsensusQueryApi,
            hash: &[u8; 32],
        ) -> Result<TransactionReceiptPublicView>;
        pub fn consensus_query_transaction_receipts_by_block_number(
            self: &BridgeConsensusQueryApi,
            block_number: u64,
        ) -> Result<Vec<TransactionReceiptPublicView>>;
    }
}
