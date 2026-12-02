//! Defines the PBFT sync generation, exact reports and public status records.

use super::*;

/// Stable stop reasons reported by the native PBFT-sync lifecycle.
pub const NETWORK_PBFT_SYNC_STOP_REASON_NONE: u8 = 0;

pub const NETWORK_PBFT_SYNC_STOP_REASON_COMPLETED: u8 = 1;

pub const NETWORK_PBFT_SYNC_STOP_REASON_INACTIVE: u8 = 2;

pub const NETWORK_PBFT_SYNC_STOP_REASON_DISCONNECTED: u8 = 3;

pub const NETWORK_PBFT_SYNC_STOP_REASON_TRANSPORT_FAILED: u8 = 4;

pub const NETWORK_PBFT_SYNC_STOP_REASON_REPLACED: u8 = 5;

pub(super) const NETWORK_PBFT_SYNC_INACTIVITY_THRESHOLD_MS: u64 = 60_000;

/// Application-root request to atomically select a peer and begin PBFT sync.
///
/// The caller supplies a canonical snapshot of currently connected peers and
/// the monotonic time at which the snapshot was taken. Rust filters and orders
/// the candidates, rejects concurrent starts, creates a new generation, and
/// initializes activity/deep-sync state. Peer/socket ownership remains outside
/// the application root; a later transport failure must stop this exact
/// generation rather than an unrelated replacement session.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkPbftSyncStartRequest {
    /// Whether to start a generation (`true`) or only select the best peer (`false`).
    pub start: bool,
    pub now_ms: u64,
    pub local_pbft_synced_period: u64,
    pub local_pbft_chain_size: u64,
    pub candidates: Vec<NetworkPbftSyncPeerCandidate>,
}

/// Result of an atomic native PBFT-sync start operation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkPbftSyncStartOutcome {
    pub status: u8,
    pub error_code: String,
    pub started: bool,
    pub has_peer: bool,
    pub peer_id: [u8; 64],
    pub peer_pbft_chain_size: u64,
    pub request_period: u64,
    pub generation: u64,
    pub deep_syncing: bool,
    pub enable_snapshot_creation: bool,
}

/// Correlation mode for PBFT synchronization responses.
pub const NETWORK_PBFT_SYNC_SOURCE_ACTIVE: u8 = 0;

pub const NETWORK_PBFT_SYNC_SOURCE_LAST: u8 = 1;

/// Request to correlate one response source with native PBFT-sync state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkPbftSyncSourceRequest {
    pub peer_id: [u8; 64],
    pub source: u8,
}

/// Result of PBFT synchronization response-source correlation.
///
/// Accepted active-source responses carry the exact generation that callers
/// must report with later activity, stop, and asynchronous executor results.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkPbftSyncSourceOutcome {
    pub accepted: bool,
    pub generation: u64,
    pub active: bool,
    pub error_code: String,
}

/// Generation-scoped report that an accepted PBFT-sync response made progress.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkPbftSyncActivityRequest {
    pub now_ms: u64,
    pub generation: u64,
    pub peer_id: [u8; 64],
}

/// Result of recording generation-scoped PBFT-sync activity.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkPbftSyncActivityOutcome {
    pub accepted: bool,
    pub generation: u64,
    pub deep_syncing: bool,
    pub error_code: String,
}

/// Generation-scoped request to stop one PBFT-sync session.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkPbftSyncStopRequest {
    pub generation: u64,
    pub peer_id: [u8; 64],
    pub reason: u8,
}

/// Result of a generation-scoped PBFT-sync stop request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkPbftSyncStopOutcome {
    pub stopped: bool,
    pub generation: u64,
    pub error_code: String,
}

/// Generation-scoped notification that the selected transport peer disconnected.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkPbftSyncDisconnectRequest {
    pub generation: u64,
    pub peer_id: [u8; 64],
    pub peer_session_id: u64,
}

/// Recovery decision after one selected-peer disconnect notification.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkPbftSyncDisconnectOutcome {
    pub stopped: bool,
    pub restart_sync: bool,
    pub generation: u64,
    pub error_code: String,
}

/// Generation-scoped inactivity check driven by the network timer lane.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkPbftSyncTickRequest {
    pub now_ms: u64,
    pub generation: u64,
}

/// Native inactivity and restart decision for one timer tick.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkPbftSyncTickOutcome {
    pub expired: bool,
    pub restart_sync: bool,
    pub generation: u64,
    pub error_code: String,
}

/// Shared application-root command envelope for generation-correlated PBFT sync.
///
/// Each command consumes only the fields required by its kind. Unknown kinds
/// are rejected without mutating lifecycle state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkPbftSyncCommandRequest {
    pub kind: u8,
    pub now_ms: u64,
    pub generation: u64,
    pub peer_id: [u8; 64],
    pub peer_session_id: u64,
    pub source: u8,
    pub reason: u8,
    pub sync_queue_size: u64,
    pub syncing_period: u64,
    pub finalized_period: u64,
    pub remote_period: u64,
    pub sync_level_size: u64,
    pub retry_count: u32,
    pub retry_delay_ms: u64,
}

/// Uniform lifecycle result returned to the physical network adapter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkPbftSyncCommandOutcome {
    pub accepted: bool,
    pub active: bool,
    pub stopped: bool,
    pub expired: bool,
    pub restart_sync: bool,
    pub retry: bool,
    pub request_next: bool,
    pub request_pending_dag_if_idle: bool,
    pub deep_syncing: bool,
    pub generation: u64,
    pub error_code: String,
}

/// Read-only public/query view of the native PBFT-sync lifecycle.
///
/// Reading this snapshot never expires or otherwise mutates a session. The
/// supplied monotonic time is used only to derive elapsed/activity durations;
/// timer-lane callers must invoke [`ConsensusNetworkService::tick_pbft_sync`]
/// to apply inactivity policy.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkPbftSyncSnapshot {
    pub active: bool,
    pub deep_syncing: bool,
    pub generation: u64,
    pub has_peer: bool,
    pub peer_id: [u8; 64],
    pub has_last_peer: bool,
    pub last_peer_id: [u8; 64],
    pub target_chain_size: u64,
    pub current_period: u64,
    pub request_period: u64,
    pub started_at_ms: u64,
    pub last_activity_ms: u64,
    pub elapsed_ms: u64,
    pub inactive_for_ms: u64,
    pub start_count: u64,
    pub stop_count: u64,
    pub inactivity_count: u64,
    pub disconnect_count: u64,
    pub last_stop_reason: u8,
}
