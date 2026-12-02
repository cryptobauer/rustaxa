//! Defines durable preflight, discard, and recovery facts and outcomes.

use super::*;

/// External state descriptor observed at the StateAPI/state-db boundary.
///
/// The descriptor is supplied by the external executor adapter after state DB
/// commit or restart. Rust uses it only as a compact audit/recovery fact: the
/// committed period must match the publication period and the committed root
/// must match the post-rewards root accepted by the Rust execution session.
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
    /// Exact StateAPI marker authored by Rust and embedded in the durable
    /// pending-publication plan before concrete commit.
    pub expected_concrete_marker_rlp: Vec<u8>,
    /// Exact provenance bytes authored by Rust for the planned committed
    /// descriptor. A committed or already-published recovery is valid only
    /// when StateAPI returns these identical bytes.
    pub expected_concrete_provenance_rlp: Vec<u8>,
    /// Provenance bytes observed from the reopened StateAPI database.
    pub observed_concrete_provenance_rlp: Vec<u8>,
    /// Pending StateAPI execution marker observed on reopen. Committed recovery
    /// requires this to be empty; an uncommitted staged transition must echo
    /// `expected_concrete_marker_rlp` exactly before it can be discarded.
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
/// Rust supplies the expected prior FinalChain descriptor. The state-db leaf
/// returns what is actually committed without advancing pending state. Native
/// execution fails closed unless periods match and, after genesis, roots match.
/// Genesis roots differ between the native and concrete state encodings, so
/// the first external block validates the genesis period but not root bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FinalChainExternalEvmPreflightRequest {
    pub request_id: [u8; 32],
    pub next_period: FinalChainBlockNumber,
    pub expected_prior: FinalChainExternalEvmCommittedStateDescriptor,
    /// Rust-owned stable chain identity used to activate/verify StateAPI policy.
    pub concrete_chain_identity: [u8; 32],
}

/// Observed concrete state-db descriptor for one preflight request.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainExternalEvmPreflightReport {
    pub request_id: [u8; 32],
    /// Opaque process-local identity of the current StateAPI transition.
    pub state_api_epoch: u64,
    pub committed: FinalChainExternalEvmCommittedStateDescriptor,
    /// Current durable StateAPI provenance. Empty is invalid once concrete-root
    /// policy is active.
    pub concrete_provenance_rlp: Vec<u8>,
    /// Exact pending StateAPI marker on reopen, or empty when no staged work exists.
    pub pending_concrete_marker_rlp: Vec<u8>,
    pub succeeded: bool,
    pub error_code: String,
}

/// Exact request to discard one StateAPI staged transition and reopen at its prior root.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainExternalEvmDiscardRequest {
    pub request_id: [u8; 32],
    /// StateAPI transition instance that owns the staged marker.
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
    /// Transition instance discarded and replaced by StateAPI.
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
