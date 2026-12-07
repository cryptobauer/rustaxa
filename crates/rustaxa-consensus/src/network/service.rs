//! Packet routing and effect queue for the application network facade.
//!
//! The service accepts operation-specific packet facts and exposes a typed
//! effect queue for the executor. The host owns peer transport, packet wrapping,
//! gossip fanout, disconnect execution, and tarcap scheduling.
//!
//! Inputs are packet-family facts, peer/source context, canonical object bytes,
//! and executor result reports. Outputs are stable routing decisions, ordered
//! network effects, and acknowledgement summaries. Canonical bytes live only in
//! the packet-family carrier or its queued effects; this API has no generic
//! shadow-ingress arena.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use super::vote_ingress::{
    PbftVoteIngressContext, PbftVoteIngressFact, PbftVoteIngressPlan, PbftVoteIngressStatus,
    plan_pbft_vote_bundle_ingress, plan_pbft_vote_ingress,
};
use crate::consensus_application::{DagBlockIngressReport, TransactionPacketIngressReport};
use crate::dag::{
    DAG_VERIFY_REJECT_ADD_BLOCK_METADATA, DAG_VERIFY_REJECT_AHEAD_BLOCK,
    DAG_VERIFY_REJECT_BLOCK_TOO_BIG, DAG_VERIFY_REJECT_EXPIRED_BLOCK,
    DAG_VERIFY_REJECT_FAILED_TIPS_VERIFICATION, DAG_VERIFY_REJECT_FAILED_VDF_VERIFICATION,
    DAG_VERIFY_REJECT_FUTURE_BLOCK, DAG_VERIFY_REJECT_INCORRECT_TRANSACTIONS_ESTIMATION,
    DAG_VERIFY_REJECT_MISSING_TIP, DAG_VERIFY_REJECT_MISSING_TRANSACTION,
    DAG_VERIFY_REJECT_NOT_ELIGIBLE,
};
use crate::dag_service::DagRuntimeNonFinalizedSyncPayload;
use crate::dag_transaction_service::TransactionGossipAccount;
use crate::final_chain::FinalChain;
use crate::pbft_chain::PbftChainService;
use crate::pbft_vote_payload::build_optimized_pbft_vote_bundle;
use crate::pbft_vote_runtime::{PbftNextVotesBundleEgressPayloads, PbftVerifiedVotesService};
use crate::period_data_queue::{DecodedPbftSyncPacketPrecheck, decode_pbft_sync_packet_precheck};
use crate::pillar_chain_service::PillarChainService;
use crate::pillar_vote_service::{
    PillarVoteRecord, PillarVoteSingleAdmissionContext, PillarVoteSingleAdmissionWithFinalChainPlan,
};
use crate::proposed_blocks::ProposedBlocksService;
use crate::transaction_queue::TransactionQueueInsertStatus;
use crate::{PbftVotePayloadRecord, inspect_canonical_pbft_vote, inspect_pillar_vote_from_rlp};
use anyhow::{Context, Result, anyhow, ensure};
use ethereum_types::H256;
use rlp::{Rlp, RlpStream};
use rustaxa_storage::Storage;
use rustaxa_types::LegacyTransactionEnvelope;
use rustaxa_types::codec::rlp::pbft::SignedPbftBlockRlp;
use rustaxa_types::pbft::PbftBlockLink;
use rustaxa_types::{
    PbftBlockMetadata, PillarVote, decode_optimized_pillar_votes_bundle_rlp,
    encode_optimized_pillar_votes_bundle_rlp,
};

mod dag_packet_effects;
mod dag_packets;
mod effects;
mod egress_plan;
mod egress_prepare;
mod egress_types;
mod next_votes_sync;
mod packet_kinds;
mod pbft_proposals;
mod pbft_sync_egress;
mod pbft_sync_packets;
mod pbft_vote_codec;
mod pbft_vote_effects;
mod pbft_vote_packets;
mod pbft_vote_routing;
mod peer_selection;
mod pillar_vote_effects;
mod pillar_vote_packets;
mod pillar_votes_sync;
mod service_binding;
mod status;
mod status_policy;
mod sync_commands;
mod sync_lifecycle;
mod sync_types;
mod transaction_packets;
mod vote_packet_report;
pub use vote_packet_report::NetworkVotePacketReport;

use dag_packets::{
    ERROR_DAG_BLOCK_DISCONNECT, ERROR_DAG_BLOCK_IGNORED, ERROR_DAG_BLOCK_MALICIOUS,
    ERROR_DAG_BLOCK_REJECTED, ERROR_DAG_BLOCK_SYNC_REQUESTED, plan_dag_block_rejection,
};
pub use dag_packets::{
    NETWORK_DAG_REJECTION_ACTION_DISCONNECT, NETWORK_DAG_REJECTION_ACTION_IGNORE,
    NETWORK_DAG_REJECTION_ACTION_MALICIOUS, NETWORK_DAG_REJECTION_ACTION_NONE,
    NETWORK_DAG_REJECTION_ACTION_REQUEST_DAG_SYNC,
    NETWORK_DAG_REJECTION_ACTION_REQUEST_PENDING_DAG, NETWORK_INGRESS_STATUS_DAG_BLOCK_DISCONNECT,
    NETWORK_INGRESS_STATUS_DAG_BLOCK_IGNORED, NETWORK_INGRESS_STATUS_DAG_BLOCK_MALICIOUS,
    NETWORK_INGRESS_STATUS_DAG_BLOCK_REJECTED, NETWORK_INGRESS_STATUS_DAG_BLOCK_SYNC_REQUESTED,
    NETWORK_INGRESS_STATUS_DAG_PACKET_MALFORMED, NETWORK_INGRESS_STATUS_DAG_SYNC_LOCAL_STALE,
    NETWORK_INGRESS_STATUS_DAG_SYNC_PERIOD_AHEAD, NETWORK_INGRESS_STATUS_DAG_SYNC_PERIOD_BEHIND,
    NETWORK_INGRESS_STATUS_DAG_SYNC_REQUEST_MALFORMED,
    NETWORK_INGRESS_STATUS_DAG_SYNC_REQUEST_THROTTLED, NetworkDagBlockIngressContext,
    NetworkDagBlockIngressReport, NetworkDagSyncIngressReport, NetworkGetDagSyncContext,
};
#[cfg(test)]
use dag_packets::{decode_dag_block_packet, decode_get_dag_sync_request};
#[cfg(test)]
use effects::{ERROR_MISMATCHED_EFFECT_RESULT, ERROR_UNKNOWN_EFFECT_ID, MAX_EFFECTS_PER_DRAIN};
pub use effects::{
    NETWORK_EFFECT_ACK_STATUS_ACCEPTED, NETWORK_EFFECT_ACK_STATUS_DUPLICATE_EFFECT_RESULT,
    NETWORK_EFFECT_ACK_STATUS_INVALID_RESULT_STATUS,
    NETWORK_EFFECT_ACK_STATUS_MISMATCHED_EFFECT_RESULT,
    NETWORK_EFFECT_ACK_STATUS_UNKNOWN_EFFECT_ID, NETWORK_EFFECT_BATCH_STATUS_OK,
    NETWORK_EFFECT_KIND_BLOCK_PEER_ORDER, NETWORK_EFFECT_KIND_CLEAR_PEER_SYNCING,
    NETWORK_EFFECT_KIND_DISCONNECT_PEER, NETWORK_EFFECT_KIND_DRIVE_CONSENSUS_PROGRESS,
    NETWORK_EFFECT_KIND_MARK_PEER_KNOWN, NETWORK_EFFECT_KIND_RECORD_CONSENSUS_OBJECT,
    NETWORK_EFFECT_KIND_REPORT_PEER, NETWORK_EFFECT_KIND_REQUEST_SYNC,
    NETWORK_EFFECT_KIND_SEND_PACKET, NETWORK_EFFECT_RESULT_STATUS_FAILED,
    NETWORK_EFFECT_RESULT_STATUS_OK, NETWORK_SYNC_KIND_PBFT_CHAIN,
    NETWORK_SYNC_KIND_PBFT_NEXT_VOTES, NetworkEffect, NetworkEffectAck, NetworkEffectBatch,
    NetworkEffectResult,
};
use egress_types::{
    EgressObjectIdentity, MAX_EGRESS_OBJECT_PROBES, MAX_PENDING_EGRESS_OPERATIONS,
    MAX_QUEUED_EGRESS_EFFECTS, PendingNetworkEgress, PendingNetworkEgressPayload,
};
pub use egress_types::{
    NETWORK_EGRESS_FAMILY_DAG_BLOCK, NETWORK_EGRESS_FAMILY_PBFT_VOTE,
    NETWORK_EGRESS_FAMILY_PBFT_VOTES_BUNDLE, NETWORK_EGRESS_FAMILY_PILLAR_VOTE,
    NETWORK_EGRESS_FAMILY_PILLAR_VOTES_REQUEST, NETWORK_EGRESS_FAMILY_TRANSACTION_GOSSIP,
    NetworkEgressPeerSnapshot, NetworkEgressPlanRequest, NetworkEgressPreparation,
    NetworkEgressPrepareRequest, NetworkEgressProbe,
};
use next_votes_sync::encode_get_next_votes_packet;
#[cfg(test)]
use next_votes_sync::{
    ERROR_NEXT_VOTES_LOOKUP_FAILED, decode_get_next_votes_packet, next_votes_request_rejection,
    validate_next_votes_payloads,
};
pub use next_votes_sync::{
    NETWORK_INGRESS_STATUS_NEXT_VOTES_NO_PREVIOUS_ROUND,
    NETWORK_INGRESS_STATUS_NEXT_VOTES_PEER_ROUND_AHEAD,
    NETWORK_INGRESS_STATUS_NEXT_VOTES_PERIOD_MISMATCH, NetworkPbftNextVotesBundlePacketRequest,
    NetworkPbftNextVotesBundleRequest,
};
pub use packet_kinds::{
    NETWORK_OBJECT_KIND_DAG_BLOCK, NETWORK_OBJECT_KIND_DAG_SYNC_EGRESS_REQUEST,
    NETWORK_OBJECT_KIND_PBFT_BLOCK, NETWORK_OBJECT_KIND_PBFT_PERIOD_DATA,
    NETWORK_OBJECT_KIND_PBFT_SYNC_EGRESS_REQUEST, NETWORK_OBJECT_KIND_PBFT_VOTE,
    NETWORK_OBJECT_KIND_PILLAR_VOTE, NETWORK_OBJECT_KIND_PILLAR_VOTE_VALIDATION,
    NETWORK_OBJECT_KIND_TRANSACTION, NETWORK_PACKET_KIND_DAG_BLOCK, NETWORK_PACKET_KIND_DAG_SYNC,
    NETWORK_PACKET_KIND_GET_DAG_SYNC, NETWORK_PACKET_KIND_GET_NEXT_VOTES_SYNC,
    NETWORK_PACKET_KIND_GET_PBFT_SYNC, NETWORK_PACKET_KIND_GET_PILLAR_VOTES_BUNDLE,
    NETWORK_PACKET_KIND_PBFT_BLOCKS_BUNDLE, NETWORK_PACKET_KIND_PBFT_SYNC,
    NETWORK_PACKET_KIND_PBFT_VOTE, NETWORK_PACKET_KIND_PBFT_VOTES_BUNDLE,
    NETWORK_PACKET_KIND_PILLAR_VOTE, NETWORK_PACKET_KIND_PILLAR_VOTES_BUNDLE,
    NETWORK_PACKET_KIND_TRANSACTION, NETWORK_REASON_BUNDLE_VOTE_MISMATCH,
    NETWORK_REASON_INVALID_PBFT_SYNC_REQUEST, NETWORK_REASON_INVALID_PILLAR_VOTES_REQUEST,
    NETWORK_REASON_PREACTIVATION_PILLAR_VOTE, NETWORK_REASON_UNSUPPORTED_BUNDLE_PROPOSE_VOTE,
};
use pbft_proposals::decode_pbft_blocks_bundle_member;
#[cfg(test)]
use pbft_proposals::{MAX_PBFT_BLOCK_EXTRA_DATA_BYTES, admit_pbft_blocks_bundle};
use pbft_sync_packets::{
    ERROR_PBFT_BLOCKS_BUNDLE_DUPLICATE_AUTHOR, ERROR_PBFT_BLOCKS_BUNDLE_INELIGIBLE_AUTHOR,
    ERROR_PBFT_BLOCKS_BUNDLE_MALFORMED, ERROR_PBFT_BLOCKS_BUNDLE_TOO_LARGE,
    MAX_VOTES_PER_BUNDLE_PACKET, encode_get_pbft_sync_packet,
};
#[cfg(test)]
use pbft_sync_packets::{
    ERROR_PBFT_SYNC_MALFORMED_REQUEST, ERROR_PBFT_SYNC_PACKET_CERT_SIGNATURE,
    ERROR_PBFT_SYNC_PACKET_CURRENT_CERT_HASH, ERROR_PBFT_SYNC_PACKET_ORDER_HASH,
    ERROR_PBFT_SYNC_PACKET_PILLAR_SCHEDULE, ERROR_PBFT_SYNC_PACKET_PREVIOUS_CERT_HASH,
    ERROR_PBFT_SYNC_PERIOD_DATA_MISSING, classify_pbft_sync_packet_precheck,
    decode_get_pbft_sync_request, encode_pbft_sync_packet, encode_proposed_block_bundles,
};
pub use pbft_sync_packets::{
    NETWORK_INGRESS_STATUS_PBFT_BLOCKS_BUNDLE_DUPLICATE_AUTHOR,
    NETWORK_INGRESS_STATUS_PBFT_BLOCKS_BUNDLE_INELIGIBLE_AUTHOR,
    NETWORK_INGRESS_STATUS_PBFT_BLOCKS_BUNDLE_MALFORMED,
    NETWORK_INGRESS_STATUS_PBFT_BLOCKS_BUNDLE_TOO_LARGE, NETWORK_INGRESS_STATUS_PBFT_SYNC_COMPLETE,
    NETWORK_INGRESS_STATUS_PBFT_SYNC_DUPLICATE_BLOCK,
    NETWORK_INGRESS_STATUS_PBFT_SYNC_HEIGHT_AHEAD,
    NETWORK_INGRESS_STATUS_PBFT_SYNC_HISTORY_UNAVAILABLE,
    NETWORK_INGRESS_STATUS_PBFT_SYNC_MALFORMED_REQUEST, NETWORK_INGRESS_STATUS_PBFT_SYNC_MALICIOUS,
    NETWORK_INGRESS_STATUS_PBFT_SYNC_PERIOD_DATA_MISSING,
    NETWORK_INGRESS_STATUS_PBFT_SYNC_UNEXPECTED_PERIOD,
    NETWORK_INGRESS_STATUS_PBFT_SYNC_UNSUPPORTED_VERSION, NetworkGetPbftSyncRequest,
};
use pbft_vote_codec::{
    decode_pbft_vote_packet, decode_pbft_votes_bundle_packet,
    decode_pbft_votes_bundle_packet_with_limit, encode_pbft_vote_egress_packet,
};
use pbft_vote_effects::{PendingVoteAdmissionContext, PendingVoteBundle};
#[cfg(feature = "packet_pipeline_bench")]
pub use pbft_vote_packets::attribution::{
    PbftVoteAttribution, PbftVoteStageCost, reset_pbft_vote_attribution, take_pbft_vote_attribution,
};
pub(crate) use pbft_vote_packets::measure_pbft_vote_stage;
use pbft_vote_packets::pbft_vote_ingress_error_code;
pub use pbft_vote_packets::{
    NetworkConsensusPacketRequest, NetworkPbftVoteAdmissionOutcome, NetworkPbftVoteIngressContext,
};
#[cfg(feature = "packet_pipeline_bench")]
pub(crate) use pbft_vote_packets::{VoteStage, measure};
pub use peer_selection::plan_max_chain_peer_selection;
use peer_selection::plan_pbft_sync_start;
pub use peer_selection::{
    NetworkPbftSyncPeerCandidate, NetworkPbftSyncStartFacts, NetworkPbftSyncStartPlan,
    NetworkPeerSelectionFacts, NetworkPeerSelectionPlan, NetworkPendingDagBlocksRequestFacts,
    NetworkPendingDagBlocksRequestPlan,
};
use pillar_vote_packets::{
    MAX_PILLAR_VOTES_PER_BUNDLE_PACKET, PendingPillarVoteAdmissionContext, PillarVoteNetworkChunk,
    decode_single_wrapped_packet,
};
#[cfg(test)]
use pillar_vote_packets::{
    NETWORK_INGRESS_STATUS_PILLAR_VOTE_INVALID_CONTEXT,
    NETWORK_INGRESS_STATUS_PILLAR_VOTE_INVALID_RLP,
};
pub use pillar_vote_packets::{NetworkPillarVoteAdmissionOutcome, NetworkPillarVoteIngressContext};
#[cfg(test)]
use pillar_votes_sync::{
    ERROR_PILLAR_VOTES_INVALID_NATIVE_RESULT, ERROR_PILLAR_VOTES_NO_DATA,
    GetPillarVotesBundleQuery, decode_get_pillar_votes_bundle_packet,
    validate_and_chunk_pillar_votes,
};
pub use pillar_votes_sync::{
    NETWORK_INGRESS_STATUS_PILLAR_VOTES_INACTIVE,
    NETWORK_INGRESS_STATUS_PILLAR_VOTES_INVALID_PERIOD,
    NETWORK_INGRESS_STATUS_PILLAR_VOTES_NO_DATA, NetworkGetPillarVotesBundlePacketRequest,
};
use pillar_votes_sync::{encode_get_pillar_votes_bundle_packet, pillar_vote_bundle_rejection};
#[cfg(test)]
use status::{
    DecodedStatusPacket, NetworkStatusFollowupRequest, decode_status_packet, encode_status_packet,
};
pub use status::{
    NetworkNodeIdentity, NetworkStatusPacketBuildOutcome, NetworkStatusPacketBuildRequest,
    NetworkStatusPacketReport, NetworkStatusPacketRequest,
};
pub use status_policy::{
    NETWORK_STATUS_PLAN_STATUS_ALREADY_SYNCING, NETWORK_STATUS_PLAN_STATUS_CHAIN_ID_MISMATCH,
    NETWORK_STATUS_PLAN_STATUS_DAG_ALREADY_SYNCED, NETWORK_STATUS_PLAN_STATUS_DAG_PERIOD_MISMATCH,
    NETWORK_STATUS_PLAN_STATUS_GENESIS_MISMATCH,
    NETWORK_STATUS_PLAN_STATUS_LIGHT_NODE_HISTORY_UNAVAILABLE,
    NETWORK_STATUS_PLAN_STATUS_NO_ELIGIBLE_PEER, NETWORK_STATUS_PLAN_STATUS_OK,
    NETWORK_STATUS_PLAN_STATUS_PENDING_PEER_PERIODIC, NETWORK_STATUS_PLAN_STATUS_SYNC_NOT_NEEDED,
};
use status_policy::{
    NetworkInitialStatusFacts, NetworkStatusSyncFacts, plan_initial_status, plan_status_sync,
};
use sync_lifecycle::NetworkPbftSyncLifecycle;
use sync_types::NETWORK_PBFT_SYNC_INACTIVITY_THRESHOLD_MS;
pub use sync_types::{
    NETWORK_PBFT_SYNC_SOURCE_ACTIVE, NETWORK_PBFT_SYNC_SOURCE_LAST,
    NETWORK_PBFT_SYNC_STOP_REASON_COMPLETED, NETWORK_PBFT_SYNC_STOP_REASON_DISCONNECTED,
    NETWORK_PBFT_SYNC_STOP_REASON_INACTIVE, NETWORK_PBFT_SYNC_STOP_REASON_NONE,
    NETWORK_PBFT_SYNC_STOP_REASON_REPLACED, NETWORK_PBFT_SYNC_STOP_REASON_TRANSPORT_FAILED,
    NetworkPbftSyncActivityOutcome, NetworkPbftSyncActivityRequest, NetworkPbftSyncCommandOutcome,
    NetworkPbftSyncCommandRequest, NetworkPbftSyncDisconnectOutcome,
    NetworkPbftSyncDisconnectRequest, NetworkPbftSyncSnapshot, NetworkPbftSyncSourceOutcome,
    NetworkPbftSyncSourceRequest, NetworkPbftSyncStartOutcome, NetworkPbftSyncStartRequest,
    NetworkPbftSyncStopOutcome, NetworkPbftSyncStopRequest, NetworkPbftSyncTickOutcome,
    NetworkPbftSyncTickRequest,
};
use transaction_packets::decode_transaction_packet;
pub use transaction_packets::{
    NETWORK_INGRESS_STATUS_TRANSACTION_PACKET_MALFORMED,
    NETWORK_INGRESS_STATUS_TRANSACTION_PACKET_TOO_LARGE,
    NETWORK_INGRESS_STATUS_TRANSACTION_REJECTED, NetworkTransactionPacketContext,
    NetworkTransactionPacketReport,
};
#[cfg(test)]
use transaction_packets::{TransactionPacketDecodeError, transaction_packet_member_is_benign};

/// Network/tarcap packet facts were accepted for operation-specific routing.
pub const NETWORK_INGRESS_STATUS_ACCEPTED: u8 = 0;

/// A native sibling lookup failed locally without implicating the peer.
pub const NETWORK_INGRESS_STATUS_LOCAL_LOOKUP_FAILED: u8 = 9;

/// A native sibling returned payloads that violated the network contract.
pub const NETWORK_INGRESS_STATUS_INVALID_NATIVE_RESULT: u8 = 10;

/// A peer supplied malformed or non-canonical packet bytes.
pub const NETWORK_INGRESS_STATUS_MALFORMED_PACKET: u8 = 11;

const ERROR_NONE: &str = "";

/// Result of routing PBFT vote ingress through the network/tarcap API.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkIngressDecision {
    /// Retained payload id associated with the decision, or zero when the
    /// caller has not associated one yet.
    pub payload_id: u64,
    /// Whether canonical bytes were already accepted at the byte-ingress stage.
    pub payload_accepted: bool,
    /// Whether this API recognized and routed the packet-specific decision.
    pub routed: bool,
    /// Stable packet-specific status code.
    pub status: u8,
    /// Stable textual status for boundary logs and tests.
    pub error_code: String,
    /// Number of network effects queued by this decision.
    pub queued_effect_count: u32,
    /// Unique application effect queued for synchronous admission correlation,
    /// or zero when no application leaf was queued.
    pub application_effect_id: u64,
}

/// Cloneable native owner of consensus network routing and sibling queries.
///
/// Every clone shares one ordered network-effect queue while retaining handles
/// to the PBFT verified-vote and pillar siblings restored by the same
/// [`crate::PbftService`]. Operation methods never hold the network mutex while
/// querying a sibling: request policy is checked first, sibling payloads are
/// copied and fully validated next, and only then are packet-ready effects
/// appended under the network lock. Poisoned locks return errors; local
/// lookup and payload-invariant failures return typed zero-effect decisions.
#[derive(Clone)]
pub struct ConsensusNetworkService {
    api: Arc<Mutex<ConsensusNetworkApi>>,
    pillar: PillarChainService,
    verified_votes: PbftVerifiedVotesService,
    chain: PbftChainService,
    proposed_blocks: ProposedBlocksService,
    manager: crate::pbft_manager::PbftManagerService,
    storage: Arc<Storage>,
    sync_level_size: u64,
    is_light_node: bool,
    light_node_history: u64,
    node_identity: NetworkNodeIdentity,
}

/// Rust-owned external network/tarcap API facade.
///
/// The facade owns an ordered network effect queue. It is intentionally small: packet-specific decoding and
/// consensus planning should be added behind this type without exposing
/// consensus managers, C++ sidecars, storage handles, or shim routes to the
/// network module.
#[derive(Debug)]
pub(crate) struct ConsensusNetworkApi {
    ficus_activation_period: u64,
    pillar_blocks_interval: u64,
    next_effect_id: u64,
    next_vote_bundle_id: u64,
    next_egress_token: u64,
    next_transaction_gossip_account: usize,
    pending_effects: VecDeque<NetworkEffect>,
    proposal_egress_effects: HashSet<u64>,
    pending_vote_admissions: HashMap<u64, PendingVoteAdmissionContext>,
    pending_vote_bundles: HashMap<u64, PendingVoteBundle>,
    pending_pillar_vote_admissions: HashMap<u64, PendingPillarVoteAdmissionContext>,
    pending_egress: HashMap<u64, PendingNetworkEgress>,
    outstanding_effects: HashMap<u64, effects::OutstandingEffect>,
    completed_dependency_status: HashMap<u64, bool>,
    pbft_sync: NetworkPbftSyncLifecycle,
}

impl Default for ConsensusNetworkApi {
    fn default() -> Self {
        Self::with_pillar_schedule(0, 10)
    }
}

fn local_network_decision(
    source_payload_id: u64,
    status: u8,
    error_code: &str,
) -> NetworkIngressDecision {
    NetworkIngressDecision {
        payload_id: source_payload_id,
        payload_accepted: source_payload_id != 0,
        routed: true,
        status,
        error_code: error_code.to_owned(),
        queued_effect_count: 0,
        application_effect_id: 0,
    }
}

fn native_lock_poisoned(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        let message = cause.to_string();
        message.contains("LOCK_POISONED") || message.contains("lock poisoned")
    })
}

#[cfg(test)]
mod tests;
