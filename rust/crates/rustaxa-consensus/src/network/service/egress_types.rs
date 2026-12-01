//! Defines egress request, snapshot, identity and owner-local pending payload types.

use super::*;

pub(super) const MAX_PENDING_EGRESS_OPERATIONS: usize = 256;

pub(super) const MAX_EGRESS_OBJECT_PROBES: usize = 5_500;

pub(super) const MAX_QUEUED_EGRESS_EFFECTS: usize = 65_536;

/// Native egress family for one bounded prepare/snapshot/plan operation.
pub const NETWORK_EGRESS_FAMILY_PBFT_VOTE: u8 = 0;

pub const NETWORK_EGRESS_FAMILY_PBFT_VOTES_BUNDLE: u8 = 1;

pub const NETWORK_EGRESS_FAMILY_PILLAR_VOTE: u8 = 2;

pub const NETWORK_EGRESS_FAMILY_DAG_BLOCK: u8 = 3;

pub const NETWORK_EGRESS_FAMILY_TRANSACTION_GOSSIP: u8 = 4;

pub const NETWORK_EGRESS_FAMILY_PILLAR_VOTES_REQUEST: u8 = 5;

/// Canonical application egress input retained only until one snapshot is committed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkEgressPrepareRequest {
    pub family: u8,
    pub transport_lane: u32,
    pub source_payload_id: u64,
    pub source_peer_id: [u8; 64],
    pub rebroadcast: bool,
    pub object_hash: [u8; 32],
    pub payload_bytes: Vec<u8>,
    pub related_payload_bytes: Vec<u8>,
}

/// Exact object identity whose known state must be sampled by transport.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkEgressProbe {
    pub probe_id: u32,
    pub object_kind: u8,
    pub object_hash: [u8; 32],
}

/// One-shot native preparation result. The token is invalid after plan/cancel.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkEgressPreparation {
    pub token: u64,
    pub probes: Vec<NetworkEgressProbe>,
}

/// Immutable transport facts for one authenticated peer and exact native probes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkEgressPeerSnapshot {
    /// Tarcap lane that owns the peer's physical socket.
    pub transport_lane: u32,
    /// Canonical 512-bit peer identity.
    pub peer_id: [u8; 64],
    /// Whether the peer is currently syncing and therefore ineligible for egress.
    pub syncing: bool,
    /// Prepared object probes already known by this peer.
    pub known_probe_ids: Vec<u32>,
    /// Peer-advertised PBFT chain size used by native target selection.
    pub pbft_chain_size: u64,
    /// Peer-advertised DAG level used as the target-selection tie breaker.
    pub dag_level: u64,
    /// Whether the peer serves only a bounded PBFT history.
    pub is_light_node: bool,
    /// Number of historical PBFT periods retained by a light node.
    pub light_node_history: u64,
}

impl Default for NetworkEgressPeerSnapshot {
    fn default() -> Self {
        Self {
            transport_lane: 0,
            peer_id: [0; 64],
            syncing: false,
            known_probe_ids: Vec::new(),
            pbft_chain_size: 0,
            dag_level: 0,
            is_light_node: false,
            light_node_history: 0,
        }
    }
}

/// Commit input for a previously prepared native egress operation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkEgressPlanRequest {
    pub token: u64,
    pub peers: Vec<NetworkEgressPeerSnapshot>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum PendingNetworkEgressPayload {
    PbftVote {
        vote_rlp: Vec<u8>,
        block_rlp: Vec<u8>,
        vote_hash: [u8; 32],
        block_hash: [u8; 32],
        period: u64,
        finalized_period: u64,
    },
    PbftVotesBundle {
        votes: Vec<PbftVotePayloadRecord>,
        block_hash: H256,
        period: u64,
        round: u64,
        step: u64,
    },
    PillarVote {
        vote_rlp: Vec<u8>,
        vote_hash: [u8; 32],
        period: u64,
    },
    DagBlock {
        block_rlp: Vec<u8>,
        block_hash: [u8; 32],
        transactions: Vec<crate::TransactionGossipEntry>,
    },
    TransactionGossip {
        accounts: Vec<TransactionGossipAccount>,
    },
    PillarVotesRequest {
        period: u64,
        pillar_block_hash: [u8; 32],
        local_pbft_syncing_period: u64,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct PendingNetworkEgress {
    pub(super) transport_lane: u32,
    pub(super) source_payload_id: u64,
    pub(super) source_peer_id: [u8; 64],
    pub(super) rebroadcast: bool,
    pub(super) probes: Vec<NetworkEgressProbe>,
    pub(super) payload: PendingNetworkEgressPayload,
}

pub(super) struct EgressObjectIdentity {
    pub(super) object_kind: u8,
    pub(super) object_hash: [u8; 32],
    pub(super) period: u64,
}
