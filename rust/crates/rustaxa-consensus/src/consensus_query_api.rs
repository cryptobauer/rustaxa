//! Public query facade for Rust-owned consensus read models.
//!
//! The facade is the narrow read-only API that RPC, GraphQL, plugins, debug
//! tools, and CLI code should call instead of reaching into consensus managers,
//! mutable sidecars, or generic storage iterators. It owns cloned references to
//! the shared storage, PBFT, and FinalChain siblings and mutates no state;
//! callers receive stable DTOs plus canonical bytes when compatibility
//! materializers still need legacy encodings.

use crate::consensus_application::production_application::{
    ApplicationComposition, ApplicationScopeSource,
};
use anyhow::{Context, Result};
use ethereum_types::{H160, H256};
use rlp::{Rlp, RlpStream};
use rustaxa_storage::{
    FINAL_CHAIN_BLOOM_INDEX_LEVELS, FINAL_CHAIN_BLOOM_INDEX_SIZE, FinalChainLogBloom, StatusField,
    Storage, decode_final_chain_log_bloom_chunk, final_chain_log_bloom_chunk_id,
};
use rustaxa_types::codec::rlp::dag::{DagBlockRlp, FinalizedDagBlockBundleRlp};
use rustaxa_types::codec::rlp::final_chain::StoredBlockHeaderRlp;
use rustaxa_types::codec::rlp::pbft::SignedPbftBlockRlp;
use rustaxa_types::dag::DagBlock;
use rustaxa_types::final_chain::StoredFinalChainBlockHeader;
use rustaxa_types::pillar::{PillarBlockData, RawPillarBlockData};
use rustaxa_types::{DposValidatorStake, PbftBlockMetadata};
use rustaxa_vdf::vdf_sortition::decode_vdf_sortition_payload;
use std::sync::Arc;
use tiny_keccak::{Hasher, Keccak};

use crate::dag_transaction_service::{
    DagNonFinalizedIndex, DagRuntimeStatus, DagTransactionService, TransactionPoolStatus,
};
use crate::final_chain::FinalChain;
use crate::network_api::NetworkPbftSyncSnapshot;
use crate::pbft_service::PbftService;
use crate::sortition::{SortitionParamsChange, THRESHOLD_UPPER_MIN_VALUE};
use crate::verified_votes::PbftVoteType;

const PBFT_BLOCK_POS_IN_PERIOD_DATA: usize = 0;
const DAG_BLOCKS_POS_IN_PERIOD_DATA: usize = 2;
const PBFT_PREV_HASH_POS: usize = 0;
const PBFT_PIVOT_HASH_POS: usize = 1;
const PBFT_ORDER_HASH_POS: usize = 2;
const PBFT_FINAL_CHAIN_HASH_POS: usize = 3;
const PBFT_PERIOD_POS: usize = 4;
const PBFT_TIMESTAMP_POS: usize = 5;
const PBFT_REWARD_VOTES_POS: usize = 6;
const PBFT_EXTRA_DATA_POS: usize = 7;
const PBFT_SIGNATURE_WITH_EXTRA_POS: usize = 8;
const PBFT_SIGNATURE_WITHOUT_EXTRA_POS: usize = 7;
const PBFT_EXTRA_DATA_FIELDS: usize = 6;
const PBFT_EXTRA_DATA_MAX_SIZE: usize = 1024;
const CERT_VOTES_POS_IN_PERIOD_DATA: usize = 1;
const PILLAR_VOTES_POS_IN_PERIOD_DATA: usize = 4;
const PBFT_CERT_VOTE_STEP: u64 = 3;
const PBFT_VOTES_BUNDLE_FIELDS: usize = 5;
const PBFT_VOTES_BUNDLE_BLOCK_HASH_POS: usize = 0;
const PBFT_VOTES_BUNDLE_PERIOD_POS: usize = 1;
const PBFT_VOTES_BUNDLE_ROUND_POS: usize = 2;
const PBFT_VOTES_BUNDLE_STEP_POS: usize = 3;
const PBFT_VOTES_BUNDLE_VOTES_POS: usize = 4;
const PBFT_OPTIMIZED_VOTE_PROOF_POS: usize = 0;
const PBFT_OPTIMIZED_VOTE_SIGNATURE_POS: usize = 1;
const FINAL_CHAIN_META_LAST_NUMBER: u32 = 1;

pub use crate::transaction_storage::{
    STORED_TRANSACTION_SOURCE_FINALIZED_REGULAR, STORED_TRANSACTION_SOURCE_FINALIZED_SYSTEM,
    STORED_TRANSACTION_SOURCE_MISSING, STORED_TRANSACTION_SOURCE_PENDING,
};
use crate::transaction_storage::{StoredTransactionLookupRequest, load_stored_transactions};

mod dag;
mod final_chain;
mod live;
mod pbft;
mod pillar;
mod transaction;

pub(crate) use pbft::pbft_cert_votes_from_period_data_bytes;
pub(crate) use pillar::finalized_pillar_data;

/// Hash lookup result returned by public query facade methods.
///
/// `found` is false when the requested durable row does not exist. When
/// `found` is true, `hash` contains the canonical 32-byte object hash in
/// Taraxa/Ethereum byte order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QueryHashLookup {
    pub found: bool,
    pub hash: [u8; 32],
}

/// Number lookup result returned by public query facade methods.
///
/// `found` is false when the requested durable row does not exist. When
/// `found` is true, `value` contains the canonical unsigned block/period number
/// decoded from Rust-owned storage bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QueryNumberLookup {
    pub found: bool,
    pub value: u64,
}

/// Optional dynamic-lambda lookup returned by public query facade methods.
///
/// `found` is false when no exact period-lambda row exists. When `found` is
/// true, `value` carries the persisted lambda in milliseconds. The query facade
/// exposes this as a dedicated public read so RPC callers do not reach into
/// generic metadata storage for consensus-owned dynamic-lambda facts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QueryPeriodLambda {
    pub found: bool,
    pub value: u32,
}

/// Storage-backed public chain statistics view.
///
/// The view contains the finalized period and status counters exposed by
/// public status/statistics endpoints. Values default to zero when the
/// corresponding storage row is absent, matching the Rust metadata repository
/// and legacy genesis behavior. `dag_blocks_count` and `transactions_count`
/// are persisted DAG/transaction-manager counters for compatibility status
/// routes; they are not live mempool, peer, or sync-progress facts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChainStatsView {
    pub pbft_period: u64,
    pub non_empty_pbft_periods: u64,
    pub dag_blocks_count: u64,
    pub transactions_count: u64,
    pub dag_blocks_executed: u64,
    pub transactions_executed: u64,
}

/// Coherent live PBFT progress exposed to public and transport readers.
///
/// Both counters are sampled from one application-owned chain head. No hashes,
/// mutation hooks, or storage handles cross the client boundary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PbftProgressView {
    pub finalized_period: u64,
    pub non_empty_finalized_periods: u64,
}

/// Storage-backed public consensus status view.
///
/// This view is the read-only status DTO for public query clients that need
/// consensus-owned finalized and DAG index facts without holding live manager
/// pointers. `latest_dag_period_found` is false when the DAG level index exists
/// but no proposal-period mapping has been persisted for that level, which can
/// happen during genesis, import, or repair windows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConsensusStatusView {
    pub final_block_number: u64,
    pub latest_dag_level: u64,
    pub latest_dag_period_found: bool,
    pub latest_dag_period: u64,
}

/// Storage-backed public view of the sortition params change active for a period.
///
/// The view is intentionally narrower than the full sortition manager state:
/// it only exposes the compatibility fields returned by the Test RPC
/// `get_sortition_change`. `found` is false when no params-change row exists at
/// or before the requested period. Malformed storage bytes are returned as query
/// errors so public adapters do not silently preserve corrupt consensus config.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SortitionParamsChangeView {
    pub found: bool,
    pub period: u64,
    pub interval_efficiency: u16,
    pub threshold_upper: u16,
    pub threshold_upper_min: u16,
}

/// Stable public view of a finalized FinalChain block.
///
/// The view combines Rust FinalChain lookup rows with the PBFT period-data hash
/// index used by public block formatters. It deliberately exposes plain values
/// and canonical stored-header bytes rather than manager pointers, storage
/// iterators, or mutable compatibility sidecars.
///
/// `found` is false when either the block header or block hash row is absent.
/// The remaining fields are defaulted in that case. For genesis, or for
/// temporary compatibility data that lacks period-data rows, `has_pbft_hash` is
/// false and `pbft_block_hash` is zero.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainBlockView {
    pub found: bool,
    pub number: u64,
    pub hash: [u8; 32],
    pub parent_hash: [u8; 32],
    pub author: [u8; 20],
    pub state_root: [u8; 32],
    pub transactions_root: [u8; 32],
    pub receipts_root: [u8; 32],
    pub log_bloom: Vec<u8>,
    pub gas_used: u64,
    pub total_reward: [u8; 32],
    /// Canonical fully materialized legacy header RLP when a live application root is attached.
    pub header_rlp: Vec<u8>,
    pub stored_header_rlp: Vec<u8>,
    pub has_pbft_hash: bool,
    pub pbft_block_hash: [u8; 32],
}

/// Stable public view of one DAG block.
///
/// The view is loaded from Rust DAG storage and contains the base facts public
/// RPC/GraphQL formatters need for DAG block JSON without exposing a live DAG
/// manager or C++ block object. `block_rlp` preserves the canonical storage
/// bytes for compatibility clients that still have to materialize a legacy C++
/// `DagBlock` at the public API edge. `finalized_period_found` distinguishes
/// non-finalized blocks from finalized blocks whose period/position index has
/// already been written.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DagBlockView {
    pub found: bool,
    pub pivot: [u8; 32],
    pub level: u64,
    pub tips: Vec<[u8; 32]>,
    pub transactions: Vec<[u8; 32]>,
    pub trx_estimations: u64,
    pub signature: Vec<u8>,
    pub block_rlp: Vec<u8>,
    pub hash: [u8; 32],
    pub sender: [u8; 20],
    pub timestamp: u64,
    pub finalized_period_found: bool,
    pub finalized_period: u64,
    pub finalized_position: u32,
    pub has_vdf: bool,
    pub vdf_proof: Vec<u8>,
    pub vdf_sol1: Vec<u8>,
    pub vdf_sol2: Vec<u8>,
    pub vdf_difficulty: u16,
}

/// Stable public view of a transaction payload resolved by transaction hash.
///
/// The view carries canonical transaction RLP plus a source classification so
/// public C++ adapters can materialize regular or system transaction objects at
/// the formatting edge without calling `TransactionManager`. `found` is false
/// when the hash is absent from both pending and finalized transaction storage.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TransactionView {
    pub found: bool,
    pub hash: [u8; 32],
    pub source: u8,
    pub location_found: bool,
    pub block_number: u64,
    pub transaction_index: u32,
    pub is_system: bool,
    pub block_hash_found: bool,
    pub block_hash: [u8; 32],
    pub transaction_rlp: Vec<u8>,
}

/// Stable public view of one transaction receipt resolved by transaction lookup.
///
/// The view is built from Rust-owned transaction location, FinalChain block
/// hash, transaction payload, and receipt indexes. The receipt remains canonical
/// RLP so C++ public adapters can keep existing JSON formatting while no longer
/// reading `FinalChain` directly for receipt lookup.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TransactionReceiptView {
    pub found: bool,
    pub transaction_hash: [u8; 32],
    pub transaction_source: u8,
    pub transaction_rlp: Vec<u8>,
    pub receipt_rlp: Vec<u8>,
    pub block_number: u64,
    pub transaction_index: u32,
    pub is_system: bool,
    pub block_hash_found: bool,
    pub block_hash: [u8; 32],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct TransactionLocationView {
    period: u64,
    position: u32,
    is_system: bool,
    block_hash: Option<[u8; 32]>,
}

/// Stable public view of optional PBFT block extra data.
///
/// `found` is false when the signed PBFT block has no compatible extra-data
/// payload. When true, version fields and optional pillar-block hash mirror the
/// legacy PBFT JSON shape without exposing a C++ `PbftBlock`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PbftBlockExtraDataView {
    pub found: bool,
    pub major_version: u16,
    pub minor_version: u16,
    pub patch_version: u16,
    pub net_version: u16,
    pub node_implementation: String,
    pub has_pillar_block_hash: bool,
    pub pillar_block_hash: [u8; 32],
}

/// Stable public view of a finalized PBFT schedule block.
///
/// The view is decoded from stored `PeriodData` and includes the PBFT block
/// facts and finalized DAG block order required by
/// `taraxa_getScheduleBlockByPeriod`. It does not materialize C++ PBFT/DAG
/// objects or expose storage iterators. `found` is false when no period data is
/// stored for the requested period.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PbftScheduleBlockView {
    pub found: bool,
    pub prev_block_hash: [u8; 32],
    pub dag_block_hash_as_pivot: [u8; 32],
    pub order_hash: [u8; 32],
    pub final_chain_hash: [u8; 32],
    pub period: u64,
    pub timestamp: u64,
    pub block_hash: [u8; 32],
    pub signature: Vec<u8>,
    pub beneficiary: [u8; 20],
    pub reward_votes: Vec<[u8; 32]>,
    pub has_extra_data: bool,
    pub extra_data: PbftBlockExtraDataView,
    pub dag_blocks_order: Vec<[u8; 32]>,
}

/// Stable public view of PBFT node-version facts.
///
/// The view is decoded from a finalized PBFT block embedded in `PeriodData`.
/// It carries only the author and semantic-version fields needed by
/// `taraxa_getNodeVersions`; the caller owns scan aggregation and JSON
/// formatting. `found` is false when no period data exists for the requested
/// period.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PbftNodeVersionView {
    pub found: bool,
    pub beneficiary: [u8; 20],
    pub major_version: u16,
    pub minor_version: u16,
    pub patch_version: u16,
}

/// Canonical PBFT vote bytes decoded from a previous-block cert-vote bundle.
///
/// `vote_rlp` is reconstructed as legacy `PbftVote::rlp(true, false)` from the
/// optimized vote entry stored in `PeriodData`, using the bundle-level block
/// hash, period, round, and step. Public adapters may materialize this at the
/// formatting edge while the storage/query authority remains Rust-owned.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PbftCertVoteRlp {
    pub vote_rlp: Vec<u8>,
}

/// Stable public view of previous-block PBFT cert votes for a finalized period.
///
/// The view is decoded from the cert-vote bundle embedded in finalized
/// `PeriodData`. It returns only bundle identity and canonical vote bytes so
/// debug/public adapters can keep legacy JSON formatting and live validation at
/// the edge without reaching into `DbStorage` for consensus-owned period data.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PbftPeriodCertVotesView {
    pub found: bool,
    pub period: u64,
    pub certified_period: u64,
    pub round: u64,
    pub step: u64,
    pub block_hash: [u8; 32],
    pub votes: Vec<PbftCertVoteRlp>,
}

/// Public/query view for one pillar validator vote-count delta.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PillarBlockViewVoteCountChange {
    pub address: [u8; 20],
    pub vote_count_change: i32,
}

/// Public/query view for one compact pillar-vote signature.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PillarBlockViewSignature {
    pub r: [u8; 32],
    pub vs: [u8; 32],
}

/// Stable public view of stored pillar block data.
///
/// The view combines the finalized pillar block stored for `pbft_period` with
/// the optimized pillar-vote bundle stored in the following period data row. It
/// carries only the fields required by `taraxa_getPillarBlockData` and avoids
/// exposing storage handles, raw period data, or C++ pillar objects.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PillarBlockDataView {
    pub found: bool,
    pub pbft_period: u64,
    pub state_root: [u8; 32],
    pub previous_pillar_block_hash: [u8; 32],
    pub bridge_root: [u8; 32],
    pub epoch: [u8; 32],
    pub validator_vote_count_changes: Vec<PillarBlockViewVoteCountChange>,
    pub block_hash: [u8; 32],
    pub signatures: Vec<PillarBlockViewSignature>,
}

/// Read-only public query facade over Rust consensus storage.
///
/// The API owns only a cloned Rust storage handle. It does not own RPC/GraphQL
/// formatting, transaction expansion, account/state reads, network sync
/// execution, or plugin lifecycle. Those callers may format returned DTOs into
/// legacy JSON or objects while this facade remains the single consensus read
/// boundary.
pub struct ConsensusQueryApi {
    composition: ApplicationComposition,
    storage: Arc<Storage>,
    live_pbft: Option<Arc<PbftService>>,
    live_final_chain: Option<Arc<FinalChain>>,
    live_dag_transaction: Option<Arc<DagTransactionService>>,
}

impl ConsensusQueryApi {
    /// Creates a public query facade over a shared Rust storage owner.
    pub fn new(storage: Arc<Storage>) -> Self {
        Self {
            composition: ApplicationComposition::Historical,
            storage,
            live_pbft: None,
            live_final_chain: None,
            live_dag_transaction: None,
        }
    }

    /// Creates the application-root query client over durable storage and the
    /// live PBFT owner.
    ///
    /// Only [`crate::ConsensusApplication`] constructs this form. Public
    /// clients can observe the current in-memory chain head without receiving
    /// a mutable PBFT service or a separately constructible chain facade.
    pub(crate) fn new_live(
        storage: Arc<Storage>,
        pbft: Arc<PbftService>,
        final_chain: Arc<FinalChain>,
        dag_transaction: Arc<DagTransactionService>,
    ) -> Self {
        Self::new_live_composed(
            storage,
            pbft,
            final_chain,
            dag_transaction,
            ApplicationComposition::Historical,
        )
    }

    pub(crate) fn new_live_composed(
        storage: Arc<Storage>,
        pbft: Arc<PbftService>,
        final_chain: Arc<FinalChain>,
        dag_transaction: Arc<DagTransactionService>,
        composition: ApplicationComposition,
    ) -> Self {
        Self {
            composition,
            storage,
            live_pbft: Some(pbft),
            live_final_chain: Some(final_chain),
            live_dag_transaction: Some(dag_transaction),
        }
    }
    pub(crate) fn is_bound_to_scope(&self, source: &Arc<ApplicationScopeSource>) -> bool {
        self.composition.is_bound_to(source)
    }
}

fn h256_bytes(bytes: &[u8]) -> Result<H256> {
    let array: [u8; 32] = bytes
        .try_into()
        .with_context(|| format!("expected 32-byte hash, got {}", bytes.len()))?;
    Ok(H256::from(array))
}

fn decode_u64_le(bytes: &[u8], context: &'static str) -> Result<u64> {
    let array: [u8; 8] = bytes
        .try_into()
        .with_context(|| format!("{context}: expected 8 bytes, got {}", bytes.len()))?;
    Ok(u64::from_le_bytes(array))
}

fn keccak256(data: &[u8]) -> H256 {
    let mut hasher = Keccak::v256();
    hasher.update(data);
    let mut out = [0u8; 32];
    hasher.finalize(&mut out);
    H256::from(out)
}

#[cfg(test)]
mod tests;
