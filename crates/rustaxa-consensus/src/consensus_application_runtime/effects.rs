//! Request and report values for effects performed outside the consensus runtime.

use crate::consensus_application::production_application::{
    ApplicationOperationScope, ApplicationScopeSource,
};

use super::CONSENSUS_OBSERVATION_KIND_FINALIZED_BLOCK;

/// Stable identity of one host effect within a restartable runtime generation.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ConsensusEffectId {
    /// Monotonic native run generation. Zero is never issued.
    pub generation: u64,
    /// Monotonic effect sequence within `generation`. Zero is never issued.
    pub sequence: u64,
}

/// Public identity for host-held signing material.
///
/// The stable wallet index selects the host key. Secret bytes never enter the
/// native application configuration or any request/report.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SigningIdentity {
    pub wallet_index: u64,
    pub address: [u8; 20],
    pub node_public_key: [u8; 64],
    pub vrf_public_key: [u8; 32],
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConsensusWaitRequest {
    pub effect_id: ConsensusEffectId,
    pub delay_ms: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConsensusWaitOutcome {
    Elapsed,
    Stopped,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConsensusWaitReport {
    pub effect_id: ConsensusEffectId,
    pub outcome: ConsensusWaitOutcome,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConsensusSignRequest {
    pub effect_id: ConsensusEffectId,
    pub wallet_index: u64,
    pub digest: [u8; 32],
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConsensusSignReport {
    pub effect_id: ConsensusEffectId,
    pub succeeded: bool,
    pub signature: Vec<u8>,
    pub error_code: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConsensusVrfRequest {
    pub effect_id: ConsensusEffectId,
    pub wallet_index: u64,
    pub message: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConsensusVrfReport {
    pub effect_id: ConsensusEffectId,
    pub succeeded: bool,
    pub proof: Vec<u8>,
    pub output: Vec<u8>,
    pub error_code: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GossipVoteRequest {
    pub effect_id: ConsensusEffectId,
    pub vote_rlp: Vec<u8>,
    pub proposed_block_rlp: Vec<u8>,
    pub rebroadcast: bool,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GossipVoteBundleRequest {
    pub effect_id: ConsensusEffectId,
    pub votes_bundle_rlp: Vec<u8>,
    pub rebroadcast: bool,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GossipPillarVoteRequest {
    pub effect_id: ConsensusEffectId,
    pub pillar_vote_rlp: Vec<u8>,
    pub rebroadcast: bool,
}
/// Requests the missing certificate votes for one current pillar anchor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RequestPillarVotes {
    pub effect_id: ConsensusEffectId,
    pub period: u64,
    pub hash: [u8; 32],
}

/// Transport request to report the peer that supplied rejected sync data.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReportMaliciousPeerRequest {
    pub effect_id: ConsensusEffectId,
    pub peer_id: [u8; 64],
    /// Generation that supplied the rejected data, or zero for legacy ingress.
    pub sync_generation: u64,
    pub evidence_rlp: Vec<u8>,
}

/// Exact canonical DAG-block transport leaf.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GossipDagBlockRequest {
    pub effect_id: ConsensusEffectId,
    pub block_hash: [u8; 32],
    pub block_rlp: Vec<u8>,
}

/// One canonical transaction requiring concrete EVM gas estimation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DagGasEstimateInput {
    pub hash: [u8; 32],
    pub transaction_rlp: Vec<u8>,
}

/// Exact unlocked DAG proposer gas-estimation leaf.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DagGasEstimateRequest {
    pub effect_id: ConsensusEffectId,
    pub proposal_period: u64,
    pub transactions: Vec<DagGasEstimateInput>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DagGasEstimateResult {
    pub hash: [u8; 32],
    pub gas_used: u64,
    pub result_rlp: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DagGasEstimateReport {
    pub effect_id: ConsensusEffectId,
    pub succeeded: bool,
    pub observed_block: u64,
    pub estimates: Vec<DagGasEstimateResult>,
    pub error_code: String,
}

pub(crate) enum OwnedDagGasOrigin<'a> {
    Pack(u64),
    Verify {
        scope: &'a ApplicationOperationScope<'a>,
        cursor_id: u64,
        block_hash: ethereum_types::H256,
    },
}

/// Exact requests from a retained native packing or verification cursor.
pub struct OwnedDagGasRequest<'a> {
    pub(crate) source: &'a ApplicationScopeSource,
    pub(crate) generation: u64,
    pub(crate) committed_period: u64,
    pub(crate) origin: OwnedDagGasOrigin<'a>,
    pub(crate) request: &'a DagGasEstimateRequest,
}

/// Settled gas for each signed transaction in the production packing batch.
pub struct OwnedDagGasReport {
    pub effect_id: ConsensusEffectId,
    pub estimates: Vec<OwnedDagGasEstimate>,
}

pub struct OwnedDagGasEstimate {
    pub hash: [u8; 32],
    pub gas_used: u64,
}

/// Public observer fact emitted after native DAG/transaction publication.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConsensusObservationRequest {
    pub effect_id: ConsensusEffectId,
    pub kind: u8,
    /// Finalized period for block observations; zero for other event kinds.
    pub period: u64,
    pub hash: [u8; 32],
    pub canonical_rlp: Vec<u8>,
}

impl ConsensusObservationRequest {
    pub fn is_finalized_block(&self) -> bool {
        self.kind == CONSENSUS_OBSERVATION_KIND_FINALIZED_BLOCK
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConsensusObservationReport {
    pub effect_id: ConsensusEffectId,
    pub succeeded: bool,
    pub error_code: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConsensusTransportReport {
    pub effect_id: ConsensusEffectId,
    pub succeeded: bool,
    pub error_code: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ConsensusTransportStatus {
    pub available: bool,
    /// Whether the host packet queue is applying proposal backpressure.
    pub packet_queue_over_limit: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EvmFinalizationRequest {
    pub effect_id: ConsensusEffectId,
    pub period_data_rlp: Vec<u8>,
    pub previous_cert_vote_rlps: Vec<Vec<u8>>,
    /// Optional host-supplied legacy vote weights. Native callers leave this
    /// empty and use the weight embedded in canonical vote RLP.
    pub previous_cert_vote_weights: Vec<u64>,
    pub finalized_dag_hashes: Vec<[u8; 32]>,
    pub blocks_per_year: u32,
    pub synchronous: bool,
    pub anchor_block_rlp: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EvmFinalizationReport {
    pub effect_id: ConsensusEffectId,
    pub succeeded: bool,
    pub status: u8,
    pub last_block_number: u64,
    pub error_code: String,
}

/// Exact FinalChain/EVM read needed to reconstruct a due pillar block after restart.
///
/// The period is the already-finalized DPoS snapshot selected by native startup
/// policy. No general state handle or query callback crosses the boundary.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PillarAnchorStateRequest {
    pub effect_id: ConsensusEffectId,
    /// Finalized state/header period selected after applying delegation delay.
    pub period: u64,
    /// Pillar block period whose DPoS validator snapshot must be returned.
    pub pillar_block_period: u64,
    /// Local signer addresses whose eligibility must be returned in order.
    pub signer_addresses: Vec<[u8; 20]>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PillarAnchorValidatorVoteCount {
    pub address: [u8; 20],
    pub vote_count: u64,
}

/// Canonical finalized state returned for one startup pillar anchor read.
///
/// `block_header_rlp` is retained for boundary diagnostics and parity; native
/// pillar construction consumes the typed state root, bridge root, and bridge
/// epoch. Failed reports must leave all payload fields empty or zeroed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PillarAnchorStateReport {
    pub effect_id: ConsensusEffectId,
    pub succeeded: bool,
    pub block_header_rlp: Vec<u8>,
    pub state_root: [u8; 32],
    pub bridge_root: [u8; 32],
    pub bridge_epoch: [u8; 32],
    /// Complete nonzero validator vote-count snapshot in canonical host order.
    pub validator_vote_counts: Vec<PillarAnchorValidatorVoteCount>,
    /// Vote counts for `request.signer_addresses`, in the same order.
    pub signer_vote_counts: Vec<u64>,
    pub total_eligible_vote_count: u64,
    pub error_code: String,
}
