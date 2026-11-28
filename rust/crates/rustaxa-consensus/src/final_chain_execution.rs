//! Plans and drives native and external EVM finalization.

use crate::concrete_state_projection::{
    FinalChainConcreteExecutionMarker, FinalChainConcreteState, FinalChainConcreteStateProvenance,
    concrete_state_bytes_digest, decode_concrete_execution_marker,
    decode_concrete_state_projection, decode_concrete_state_provenance,
    encode_concrete_execution_marker, encode_concrete_rewards_input,
    encode_concrete_state_provenance,
};
use crate::final_chain::{
    DPOS_CONTRACT_ADDRESS, FinalChain, SLASHING_CONTRACT_ADDRESS,
    external_evm_pending_publication_marker,
};
use crate::rewards_stats::{
    FinalizedRewardsPeriodFact, RewardCertVoteFact, RewardDagBlockFact, RewardTransactionFact,
    RewardsStatsPeriodRlp,
};
use anyhow::{Context, ensure};
use ethereum_types::{H160, H256, U256};
use keccak_hasher::KeccakHasher;
use rustaxa_types::codec::rlp::final_chain::{
    LegacyBlockHeaderRlp, LegacyBlockHeaderRlpInput, StoredBlockHeaderRlp,
    StoredBlockHeaderRlpOwned,
};
use rustaxa_types::codec::rlp::pbft::SignedPbftBlockRlp;
use rustaxa_types::{
    FinalChainBlockNumber, FinalChainGas, FinalChainGasPrice, FinalChainLogBloom, FinalChainNonce,
    FinalChainTransactionPosition, FinalChainTransactionValue, FinalizationDagBlock,
    FinalizationTransaction, LegacySystemTransactionInput, LegacyTransactionEnvelope,
    StoredFinalChainBlockHeader, encode_legacy_system_transaction,
};
use triehash::ordered_trie_root;

/// Explicit native-reference execution mode retained for focused Rust unit and
/// pure-reference coverage. Production finalization uses the concrete-enabled
/// mode so every period receives an exact concrete state root.
pub const FINAL_CHAIN_EXECUTION_MODE_NATIVE_ONLY: u8 = 0;
/// Production mode that transitions every finalized period through the
/// concrete EVM/state-db leaf, including empty, native-transfer, DPoS, and
/// slashing-only periods.
pub const FINAL_CHAIN_EXECUTION_MODE_EXTERNAL_EVM_ALLOWED: u8 = 1;

/// Session is ready to expose the next execution step.
pub const FINAL_CHAIN_EXECUTION_STATUS_READY: u8 = 0;
/// Session completed a native Rust commit.
pub const FINAL_CHAIN_EXECUTION_STATUS_COMPLETE: u8 = 1;
/// Session is waiting for an external EVM execution report.
pub const FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM: u8 = 2;
/// Session rejected the request or report.
pub const FINAL_CHAIN_EXECUTION_STATUS_REJECTED: u8 = 3;
/// Session was aborted by its owner.
pub const FINAL_CHAIN_EXECUTION_STATUS_ABORTED: u8 = 4;
/// Session is waiting for post-execution external EVM rewards/state-root facts.
pub const FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM_REWARDS: u8 = 5;
/// Session is waiting for bridge fact collection and Rust-planned system transaction RLPs.
pub const FINAL_CHAIN_EXECUTION_STATUS_WAITING_SYSTEM_TRANSACTIONS: u8 = 6;
/// Session has built external-EVM commit facts and is ready to derive a
/// publication plan, but live storage commit remains disabled.
pub const FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM_PUBLICATION: u8 = 7;
/// Session has derived publication facts and is waiting for external EVM state
/// lifecycle confirmation.
pub const FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM_LIFECYCLE: u8 = 8;
/// Session has accepted Rust-validated external EVM state commit intent and is
/// waiting for the executor boundary to report the actual staged-state outcome.
pub const FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM_STATE_COMMIT: u8 = 9;
/// Session has accepted committed external EVM lifecycle facts and is waiting
/// for the Rust-owned FinalChain storage publication batch.
pub const FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM_STORAGE_PUBLICATION: u8 = 10;

/// No work remains for the current session state.
pub const FINAL_CHAIN_EXECUTION_ACTION_COMPLETE: u8 = 0;
/// Commit the request through the Rust native/DPoS/slashing finalizer.
pub const FINAL_CHAIN_EXECUTION_ACTION_COMMIT_NATIVE: u8 = 1;
/// Execute arbitrary EVM transactions through an external executor port.
pub const FINAL_CHAIN_EXECUTION_ACTION_EXECUTE_EXTERNAL_EVM: u8 = 2;
/// Reject the request and keep FinalChain storage untouched.
pub const FINAL_CHAIN_EXECUTION_ACTION_REJECT: u8 = 3;
/// Distribute rewards through the external EVM executor boundary.
pub const FINAL_CHAIN_EXECUTION_ACTION_DISTRIBUTE_EXTERNAL_EVM_REWARDS: u8 = 4;
/// Provide system transactions before the external EVM executor request is
/// emitted.
pub const FINAL_CHAIN_EXECUTION_ACTION_PROVIDE_SYSTEM_TRANSACTIONS: u8 = 5;
/// Derive the Rust-owned external-EVM publication facts without mutating
/// storage.
pub const FINAL_CHAIN_EXECUTION_ACTION_PLAN_EXTERNAL_EVM_PUBLICATION: u8 = 6;
/// Report the external EVM staged-state lifecycle before storage publication.
pub const FINAL_CHAIN_EXECUTION_ACTION_REPORT_EXTERNAL_EVM_LIFECYCLE: u8 = 7;
/// Request Rust approval before committing externally staged EVM state.
pub const FINAL_CHAIN_EXECUTION_ACTION_REQUEST_EXTERNAL_EVM_STATE_COMMIT: u8 = 8;
/// Publish the Rust-owned external EVM FinalChain storage batch.
pub const FINAL_CHAIN_EXECUTION_ACTION_PUBLISH_EXTERNAL_EVM_STORAGE: u8 = 9;

/// Regular native value transfer.
pub const FINAL_CHAIN_EXECUTION_TX_KIND_NATIVE_VALUE_TRANSFER: u8 = 0;
/// Native Rust DPoS contract action.
pub const FINAL_CHAIN_EXECUTION_TX_KIND_DPOS_CONTRACT: u8 = 1;
/// Native Rust slashing contract action.
pub const FINAL_CHAIN_EXECUTION_TX_KIND_SLASHING_CONTRACT: u8 = 2;
/// External EVM contract call.
pub const FINAL_CHAIN_EXECUTION_TX_KIND_EXTERNAL_EVM_CALL: u8 = 3;
/// External EVM contract creation.
pub const FINAL_CHAIN_EXECUTION_TX_KIND_EXTERNAL_EVM_CREATE: u8 = 4;
/// Bridge-provided system transaction appended before external EVM execution.
pub const FINAL_CHAIN_EXECUTION_TX_KIND_SYSTEM: u8 = 5;

/// Successful external EVM report.
pub const FINAL_CHAIN_EVM_REPORT_STATUS_SUCCESS: u8 = 0;
/// External EVM executor rejected the requested execution.
pub const FINAL_CHAIN_EVM_REPORT_STATUS_REJECTED: u8 = 1;

/// Successful external EVM rewards/state-root report.
pub const FINAL_CHAIN_EVM_REWARDS_REPORT_STATUS_SUCCESS: u8 = 0;
/// External EVM rewards/state-root executor rejected the requested distribution.
pub const FINAL_CHAIN_EVM_REWARDS_REPORT_STATUS_REJECTED: u8 = 1;

/// External EVM staged state was committed by the executor boundary.
pub const FINAL_CHAIN_EVM_LIFECYCLE_STATUS_COMMITTED: u8 = 0;
/// External EVM staged state was discarded by the executor boundary.
pub const FINAL_CHAIN_EVM_LIFECYCLE_STATUS_DISCARDED: u8 = 1;
/// External EVM staged state was rejected or never reached a commit-capable state.
pub const FINAL_CHAIN_EVM_LIFECYCLE_STATUS_REJECTED: u8 = 2;

/// External EVM publication can be committed once storage publication is wired.
pub const FINAL_CHAIN_EVM_COMMIT_DECISION_READY_TO_PUBLISH: u8 = 0;
/// External EVM publication cannot be committed.
pub const FINAL_CHAIN_EVM_COMMIT_DECISION_REJECTED: u8 = 1;

/// External EVM staged state can be committed by the executor boundary.
pub const FINAL_CHAIN_EVM_STATE_COMMIT_INTENT_READY_TO_COMMIT: u8 = 0;
/// External EVM staged state must not be committed by the executor boundary.
pub const FINAL_CHAIN_EVM_STATE_COMMIT_INTENT_REJECTED: u8 = 1;

/// External EVM publication was applied to Rust FinalChain storage.
pub const FINAL_CHAIN_EVM_PUBLICATION_STATUS_APPLIED: u8 = 0;
/// External EVM publication was rejected before mutating storage.
pub const FINAL_CHAIN_EVM_PUBLICATION_STATUS_REJECTED: u8 = 1;
/// External EVM publication was already present with matching block indexes.
pub const FINAL_CHAIN_EVM_PUBLICATION_STATUS_ALREADY_APPLIED: u8 = 2;

/// A FinalChain snapshot was persisted or was already available for the publication period.
pub const FINAL_CHAIN_EVM_PUBLICATION_SNAPSHOT_STATUS_AVAILABLE: u8 = 0;
/// A FinalChain snapshot was not produced because the accepted external-EVM boundary cannot expose a full snapshot yet.
pub const FINAL_CHAIN_EVM_PUBLICATION_SNAPSHOT_STATUS_UNAVAILABLE_EXTERNAL_EVM_BOUNDARY: u8 = 1;
/// A FinalChain snapshot was not evaluated because publication was rejected or no block was published.
pub const FINAL_CHAIN_EVM_PUBLICATION_SNAPSHOT_STATUS_NOT_EVALUATED: u8 = 2;

/// External EVM publication audit matched all persisted FinalChain rows.
pub const FINAL_CHAIN_EVM_PUBLICATION_AUDIT_STATUS_MATCHED: u8 = 0;
/// External EVM publication audit found a missing or mismatched persisted row.
pub const FINAL_CHAIN_EVM_PUBLICATION_AUDIT_STATUS_MISMATCH: u8 = 1;

/// Recovery may publish the durable marker because concrete state committed
/// the exact planned period and post-rewards root.
pub const FINAL_CHAIN_EVM_RECOVERY_DECISION_READY_TO_PUBLISH: u8 = 0;
/// Recovery found the exact FinalChain block already durable and may clear the
/// duplicate marker without publishing it again.
pub const FINAL_CHAIN_EVM_RECOVERY_DECISION_ALREADY_PUBLISHED: u8 = 1;
/// Recovery proved concrete state never advanced beyond the exact prior
/// descriptor, so the abandoned marker may be cleared without publication.
pub const FINAL_CHAIN_EVM_RECOVERY_DECISION_CLEAR_UNCOMMITTED: u8 = 2;
/// Recovery facts are missing, stale, conflicting, ahead, or otherwise
/// ambiguous; the durable marker must remain for operator-visible recovery.
pub const FINAL_CHAIN_EVM_RECOVERY_DECISION_REJECTED: u8 = 3;

mod application_leaf;
mod application_task;
mod commit_plan;
mod concrete_failure;
mod evm_report;
mod execution_encoding;
mod execution_types;
mod lifecycle;
mod publication;
mod publication_identity;
mod publication_plan;
mod recovery;
mod recovery_decision;
mod recovery_types;
mod reward_plan;
mod session;
mod state_commit;
mod state_validation;
mod system_transactions;
mod transaction_plan;

use application_leaf::committed_application_report;
pub use application_leaf::{FinalChainApplicationExecutionReport, FinalChainExecutionLeaf};
pub use application_task::execute_final_chain_application_task;
pub(crate) use commit_plan::build_external_evm_commit_plan;
pub use commit_plan::{
    FinalChainExternalEvmCommitPlan, final_chain_execution_session_plan_external_evm_commit,
};
use commit_plan::{commit_plan_post_rewards_root, commit_plan_post_transaction_root};
#[cfg(test)]
use concrete_failure::validate_state_api_epoch_observation;
use concrete_failure::{
    classify_ambiguous_concrete_commit, discard_concrete_after_failure,
    orphaned_concrete_discard_request, validate_discard_epoch_transition,
    validate_reopened_state_api_epoch,
};
use evm_report::final_chain_execution_session_bind_external_evm_prior_state;
pub use evm_report::{
    final_chain_execution_session_report_evm,
    final_chain_execution_session_report_evm_with_final_chain,
};
pub use execution_encoding::encode_external_evm_receipt;
pub(crate) use execution_encoding::{add_bloom_value, block_log_bloom, u256_to_nonce_bytes};
use execution_encoding::{
    encode_receipts_rlp, h256_from_slice, ordered_root, u256_from_big_endian, u256_to_big_endian,
    validate_and_clone_external_evm_receipt,
};
pub use execution_types::{
    FinalChainEvmExecutionReport, FinalChainEvmExecutionRequest, FinalChainEvmLog,
    FinalChainEvmLogTopic, FinalChainEvmTransactionInput, FinalChainEvmTransactionResult,
    FinalChainExecutionCommitReport, FinalChainExecutionRequest, FinalChainExecutionStep,
};
pub use lifecycle::{
    FinalChainExternalEvmCommitDecision, FinalChainExternalEvmLifecycleReport,
    final_chain_execution_session_report_external_evm_lifecycle,
    final_chain_execution_session_report_external_evm_state_commit_result,
};
pub use publication::{
    final_chain_execution_session_persist_external_evm_pending_publication,
    final_chain_execution_session_publish_external_evm_publication,
};
use publication_identity::{
    concrete_execution_plan_hash, concrete_rewards_plan_hash, concrete_transactions_hash,
};
pub(crate) use publication_identity::{
    final_chain_external_evm_commit_decision_id, final_chain_external_evm_lifecycle_id,
    final_chain_external_evm_publication_plan_id,
};
pub(crate) use publication_plan::build_external_evm_publication_plan;
use publication_plan::rejected_external_evm_publication_plan;
pub use publication_plan::{
    FinalChainExternalEvmPublicationAuditReport, FinalChainExternalEvmPublicationPlan,
    FinalChainExternalEvmPublicationReport, FinalChainExternalEvmRewardsStatsUpdate,
    FinalChainExternalEvmTransactionPublication, FinalChainProposalPeriodDagLevelUpdate,
    final_chain_execution_session_attach_external_evm_proposal_period_dag_level,
    final_chain_execution_session_plan_external_evm_publication,
};
#[cfg(test)]
use recovery::recovery_report_completed;
pub use recovery::{
    FinalChainRecoveryLeaf, initialize_and_recover_final_chain_application_state_at_joint_startup,
    recover_final_chain_application_state,
};
pub use recovery_decision::{
    external_evm_recovery_discard_request, validate_external_evm_recovery_fact,
};
pub use recovery_types::{
    FinalChainExternalEvmCommittedStateDescriptor, FinalChainExternalEvmDiscardReport,
    FinalChainExternalEvmDiscardRequest, FinalChainExternalEvmPreflightReport,
    FinalChainExternalEvmPreflightRequest, FinalChainExternalEvmRecoveryDecision,
    FinalChainExternalEvmRecoveryFact,
};
pub use reward_plan::{
    FinalChainEvmRewardsReport, FinalChainEvmRewardsRequest,
    FinalChainPreparedExternalEvmRewardsStatsPlan,
    final_chain_execution_session_attach_external_evm_rewards_stats,
};
use reward_plan::{
    build_external_evm_rewards_fact, build_external_evm_rewards_request,
    session_external_evm_rewards_stats_plan,
};
pub use session::{
    abort_final_chain_execution_session, commit_final_chain_execution_session,
    create_final_chain_execution_session, final_chain_execution_session_next,
};
pub use state_commit::{
    FinalChainExternalEvmStateCommitIntent, FinalChainExternalEvmStateCommitRequest,
    FinalChainExternalEvmStateCommitResult,
    final_chain_execution_session_prepare_external_evm_state_commit,
    final_chain_execution_session_prepare_external_evm_state_commit_with_delayed_view,
    final_chain_execution_session_prepare_external_evm_state_commit_with_native_context,
    final_chain_execution_session_request_external_evm_state_commit,
};
use state_validation::{
    validate_concrete_execution_results, validate_external_evm_state_commit_facts,
    validate_external_evm_state_commit_result_facts,
};
pub(crate) use system_transactions::decode_system_transaction_inputs;
pub use system_transactions::{
    FinalChainSystemTransactionFactsRequest, FinalChainSystemTransactionPlan,
    FinalChainSystemTransactionPlanFact, FinalChainSystemTransactionReport,
    FinalChainSystemTransactionRequest, final_chain_execution_session_report_system_transactions,
    plan_external_evm_system_transactions,
};
use system_transactions::{
    bind_system_transaction_facts, encode_system_transaction_hashes_rlp,
    system_transaction_request_id,
};
#[cfg(test)]
use system_transactions::{
    final_chain_execution_session_report_system_transactions_with_count, solidity_no_arg_call,
};
use transaction_plan::{
    classify_ordered_execution_transactions, count_external_evm_transactions, execution_request_id,
    validate_combined_transaction_count, validate_regular_transaction_count,
};

/// Rust-owned runtime session for one FinalChain finalization request.
///
/// The session classifies the transaction set once. Explicit reference-mode
/// requests may retain the native commit path, while production
/// external-enabled requests always expose a concrete transition, including
/// empty or native-supported periods. The session validates every descriptor
/// and report before publication may proceed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FinalChainExecutionSession {
    request: FinalChainExecutionRequest,
    metadata: rustaxa_types::PbftBlockMetadata,
    block_number: FinalChainBlockNumber,
    evm_request: Option<FinalChainEvmExecutionRequest>,
    status: u8,
    system_transaction_request: Option<FinalChainSystemTransactionRequest>,
    system_transactions: Vec<FinalChainEvmTransactionInput>,
    report: Option<FinalChainEvmExecutionReport>,
    rewards_request: Option<FinalChainEvmRewardsRequest>,
    pub(crate) prepared_rewards_stats_plan: Option<FinalChainPreparedExternalEvmRewardsStatsPlan>,
    external_evm_commit_plan: Option<FinalChainExternalEvmCommitPlan>,
    external_evm_publication_plan: Option<FinalChainExternalEvmPublicationPlan>,
    external_evm_state_commit_intent: Option<FinalChainExternalEvmStateCommitIntent>,
    external_evm_commit_decision: Option<FinalChainExternalEvmCommitDecision>,
    prepared_reward_scheduler_successor:
        Option<crate::final_chain::reward_scheduler::FinalChainPreparedRewardSchedulerSuccessor>,
    reward_scheduler_publication_binding:
        Option<crate::final_chain::reward_scheduler::FinalChainRewardSchedulerPublicationBinding>,
    error_code: String,
}

#[cfg(test)]
mod tests;
