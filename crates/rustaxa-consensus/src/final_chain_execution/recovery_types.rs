//! Defines durable preflight, discard, and recovery facts and outcomes.

use super::*;

/// Period and root observed in the concrete state store.
///
/// Preflight checks the predecessor. Publication checks the period and
/// post-rewards root of the new block.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FinalChainExternalEvmCommittedStateDescriptor {
    pub period: FinalChainBlockNumber,
    pub state_root: [u8; 32],
}

/// Durable facts used to arbitrate one pending concrete-state publication.
///
/// This is deliberately a read-only planning input. The caller loads the
/// marker, FinalChain rows, and concrete committed descriptor; Rust validates
/// their exact identity and returns a decision without clearing a marker or
/// publishing storage.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainExternalEvmRecoveryFact {
    pub lifecycle_id: [u8; 32],
    pub request_id: [u8; 32],
    pub plan_id: [u8; 32],
    pub period: FinalChainBlockNumber,
    pub publication_block_hash: [u8; 32],
    pub prior_state: FinalChainExternalEvmCommittedStateDescriptor,
    pub post_transaction_state_root: [u8; 32],
    pub post_rewards_state_root: [u8; 32],
    pub finalized_head: FinalChainExternalEvmCommittedStateDescriptor,
    pub finalized_block_hash: Option<[u8; 32]>,
    pub finalized_block_state: Option<FinalChainExternalEvmCommittedStateDescriptor>,
    pub committed_state: Option<FinalChainExternalEvmCommittedStateDescriptor>,
    /// Concrete marker included in the durable plan before commit.
    pub expected_concrete_marker_rlp: Vec<u8>,
    /// Exact provenance bytes authored by Rust for the planned committed
    /// descriptor. A committed or already-published recovery is valid only
    /// when the concrete store returns identical bytes.
    pub expected_concrete_provenance_rlp: Vec<u8>,
    /// Provenance bytes from the reopened concrete store.
    pub observed_concrete_provenance_rlp: Vec<u8>,
    /// Pending marker on reopen. A committed transition requires an empty
    /// marker. Discard requires an exact match with `expected_concrete_marker_rlp`.
    pub pending_concrete_marker_rlp: Vec<u8>,
}

/// Non-mutating recovery decision for one durable lifecycle marker.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainExternalEvmRecoveryDecision {
    pub lifecycle_id: [u8; 32],
    pub request_id: [u8; 32],
    pub plan_id: [u8; 32],
    pub period: FinalChainBlockNumber,
    pub publication_block_hash: [u8; 32],
    pub status: u8,
    pub error_code: String,
}

/// Exact read-only preflight for a concrete external-EVM execution.
///
/// The committed period and root must both match the FinalChain predecessor,
/// including at genesis. The check does not advance the concrete state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FinalChainExternalEvmPreflightRequest {
    pub request_id: [u8; 32],
    pub next_period: FinalChainBlockNumber,
    pub expected_prior: FinalChainExternalEvmCommittedStateDescriptor,
    /// Expected chain identity derived from the genesis configuration.
    pub concrete_chain_identity: [u8; 32],
}

/// Observed concrete state-db descriptor for one preflight request.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainExternalEvmPreflightReport {
    pub request_id: [u8; 32],
    /// Process-local identity of the live executor.
    pub state_api_epoch: u64,
    pub committed: FinalChainExternalEvmCommittedStateDescriptor,
    /// Durable provenance used to verify the concrete state and store pairing.
    pub concrete_provenance_rlp: Vec<u8>,
    /// Pending marker on reopen, or empty when no staged work exists.
    pub pending_concrete_marker_rlp: Vec<u8>,
    pub succeeded: bool,
    pub error_code: String,
}

/// Request to discard one staged transition and reopen at its prior root.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainExternalEvmDiscardRequest {
    pub request_id: [u8; 32],
    /// Execution epoch that owns the staged marker.
    pub expected_state_api_epoch: u64,
    pub period: FinalChainBlockNumber,
    pub concrete_marker_rlp: Vec<u8>,
    pub marker_hash: [u8; 32],
    pub prior_state: FinalChainExternalEvmCommittedStateDescriptor,
}

/// Echoed discard result. Success requires the exact prior committed descriptor.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainExternalEvmDiscardReport {
    pub request_id: [u8; 32],
    /// Execution epoch replaced during discard.
    pub previous_state_api_epoch: u64,
    /// New transition instance created by the verified reopen.
    pub state_api_epoch: u64,
    pub period: FinalChainBlockNumber,
    pub concrete_marker_rlp: Vec<u8>,
    pub marker_hash: [u8; 32],
    pub prior_state: FinalChainExternalEvmCommittedStateDescriptor,
    pub committed_state: FinalChainExternalEvmCommittedStateDescriptor,
    pub succeeded: bool,
    pub error_code: String,
}
