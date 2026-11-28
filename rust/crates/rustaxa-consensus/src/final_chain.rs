use crate::concrete_state_projection::{
    FINAL_CHAIN_CONCRETE_INVOCATION_NORMAL, FINAL_CHAIN_CONCRETE_INVOCATION_OWN_FRAME_REVERTED,
    FinalChainConcreteAccountProjection, FinalChainConcreteIdentity, FinalChainConcreteInvocation,
    FinalChainConcreteStateProjection, FinalChainConcreteStorageProjection,
    decode_concrete_execution_marker, encode_concrete_evm_transaction,
};
use crate::dag::{
    DAG_VERIFY_DPOS_STATUS_ELIGIBLE, DAG_VERIFY_DPOS_STATUS_NOT_CHECKED,
    DAG_VERIFY_DPOS_STATUS_NOT_ELIGIBLE, DAG_VERIFY_DPOS_STATUS_SNAPSHOT_UNAVAILABLE,
    DagDposAuthorizationFacts,
};
use crate::dpos_reward_graph::{
    DposRewardGraph, DposRewardGraphError, DposRewardIndex, Node, NodeKey,
    decode_dpos_reward_graph, encode_dpos_reward_graph,
};
use crate::final_chain_execution::{
    FINAL_CHAIN_EVM_COMMIT_DECISION_READY_TO_PUBLISH,
    FINAL_CHAIN_EVM_PUBLICATION_AUDIT_STATUS_MATCHED,
    FINAL_CHAIN_EVM_PUBLICATION_AUDIT_STATUS_MISMATCH,
    FINAL_CHAIN_EVM_PUBLICATION_SNAPSHOT_STATUS_AVAILABLE,
    FINAL_CHAIN_EVM_PUBLICATION_SNAPSHOT_STATUS_NOT_EVALUATED,
    FINAL_CHAIN_EVM_PUBLICATION_STATUS_ALREADY_APPLIED, FINAL_CHAIN_EVM_PUBLICATION_STATUS_APPLIED,
    FINAL_CHAIN_EVM_PUBLICATION_STATUS_REJECTED,
    FINAL_CHAIN_EVM_RECOVERY_DECISION_ALREADY_PUBLISHED,
    FINAL_CHAIN_EVM_RECOVERY_DECISION_CLEAR_UNCOMMITTED,
    FINAL_CHAIN_EVM_RECOVERY_DECISION_READY_TO_PUBLISH,
    FINAL_CHAIN_EXECUTION_TX_KIND_DPOS_CONTRACT,
    FINAL_CHAIN_EXECUTION_TX_KIND_NATIVE_VALUE_TRANSFER,
    FINAL_CHAIN_EXECUTION_TX_KIND_SLASHING_CONTRACT, FinalChainEvmTransactionInput,
    FinalChainExternalEvmCommitDecision, FinalChainExternalEvmCommittedStateDescriptor,
    FinalChainExternalEvmPublicationAuditReport, FinalChainExternalEvmPublicationPlan,
    FinalChainExternalEvmPublicationReport, FinalChainExternalEvmRecoveryFact,
    FinalChainExternalEvmRewardsStatsUpdate, FinalChainExternalEvmStateCommitIntent,
    FinalChainPreparedExternalEvmRewardsStatsPlan, external_evm_recovery_discard_request,
    final_chain_external_evm_commit_decision_id, final_chain_external_evm_lifecycle_id,
    final_chain_external_evm_publication_plan_id, validate_external_evm_recovery_fact,
};
use crate::rewards_stats::{
    FinalizedRewardsPeriodFact, RewardCertVoteFact, RewardDagBlockFact, RewardTransactionFact,
    RewardsBlockDistribution, RewardsFrequencyRule, RewardsStatsConfig, RewardsStatsPeriodRlp,
    RewardsStatsRuntime, RewardsStatsStatus, decode_rewards_block_distributions,
};
use crate::slashing::{
    LegacyDoubleVotingProofDecodeError, VerifiedLegacyDoubleVotingProof,
    verify_legacy_double_voting_proof_call_data,
};
use anyhow::{Context, Result, ensure};
use ethereum_types::{H256, U256};
use k256::ecdsa::VerifyingKey;
use k256::elliptic_curve::{Group, PrimeField, sec1::ToEncodedPoint};
use k256::{ProjectivePoint, Scalar};
use keccak_hasher::KeccakHasher;
use num_bigint::{BigInt, BigUint};
use rlp::Rlp;
use rustaxa_storage::{
    FINAL_CHAIN_BLOOM_INDEX_LEVELS, FINAL_CHAIN_BLOOM_INDEX_SIZE, FinalChainExecutionStatus,
    FinalChainExternalEvmPendingPublication, FinalChainLogBloom, FinalChainLogBloomIndexUpdate,
    FinalChainPeriodSystemTransactionsUpdate, FinalChainProposalPeriodDagLevelUpdate,
    FinalChainRewardsStatsUpdate, FinalChainTransactionIndexUpdate, StatusField, Storage,
    decode_final_chain_log_bloom_chunk, final_chain_log_bloom_chunk_id,
};
use rustaxa_types::codec::rlp::final_chain::{
    LegacyBlockHeaderRlp, LegacyBlockHeaderRlpInput, StoredBlockHeaderRlp,
    StoredBlockHeaderRlpOwned,
};
use rustaxa_types::codec::rlp::pbft::SignedPbftBlockRlp;
use rustaxa_types::transaction::intrinsic_gas;
use rustaxa_types::{
    Account, DposTokenAmount, DposValidatorMetadata, DposValidatorStake, DposValidatorVoteCount,
    FinalChainBlockNumber, FinalChainCallLog, FinalChainCallOutcome, FinalChainCallRequest,
    FinalChainGas, FinalChainNonce, FinalChainRewardsConfig, FinalChainTransactionPosition,
    FinalizationDagBlock, FinalizationTransaction, GenesisAccount, GenesisDposConfig,
    GenesisValidator, StoredFinalChainBlockHeader,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::sync::Mutex;
use triehash::ordered_trie_root;

use self::native_session::account::{
    CheckpointDposCallAccounts, DposAccountPort, transfer_dpos_contract_balance,
};

mod concrete_genesis;
#[cfg(any(test, feature = "production_integration_test"))]
mod genesis_inputs_for_test;
#[allow(dead_code)]
mod native_predecessor;
mod owner_publication;
pub(crate) use native_predecessor::{
    NativePredecessorCapture, NativePredecessorLimits, NativePredecessorUnavailable,
    PreparedNativePredecessor,
};
#[cfg(feature = "synthetic-fixtures")]
mod synthetic_fixture;
#[cfg(feature = "synthetic-fixtures")]
pub use synthetic_fixture::FinalChainSyntheticDonor;

/// Effective genesis allocation supplied to the Ficus-aware constructor.
/// Account balances already exclude genesis delegation debits. This container
/// preserves both vectors unchanged; the constructor retains validation and
/// restart behavior and credits each validator's escrow exactly once.
pub struct FinalChainGenesisAllocation {
    /// Effective ordinary accounts in the caller's original order.
    pub accounts: Vec<GenesisAccount>,
    /// Validators and their original genesis delegations.
    pub validators: Vec<GenesisValidator>,
}

/// Exact projection identity supplied by the existing execution owner.
/// Every field remains independently checked by projection replay. Packing the
/// fields does not infer, replace, or relax any root, period or epoch binding.
pub(crate) struct FinalChainProjectionIdentity {
    pub(crate) request_id: [u8; 32],
    pub(crate) state_api_epoch: u64,
    pub(crate) block_number: FinalChainBlockNumber,
    pub(crate) block_author: [u8; 20],
}

#[cfg(test)]
mod current_rewards_scheduler_reference_tests;

mod native_admission;
pub mod native_session;
pub(crate) mod reward_scheduler;
use native_session::context_replay::{
    absent_slashing_cleanup_input, validate_native_context_final_storage,
    validate_native_context_reward_accounts, validate_native_context_transaction_storage,
};
use reward_scheduler::{
    FinalChainPreparedRewardSchedulerSuccessor, FinalChainRewardSchedulerPublicationBinding,
    FinalChainRewardSchedulerRuntime,
};

#[derive(Clone, Copy)]
enum FinalChainCorrectionPolicy {
    Fixed(rustaxa_types::evm_correction::CorrectionStage),
    Activation(Option<FinalChainBlockNumber>),
}

/// Rust final-chain domain surface used by the C++ shim.
pub struct FinalChain {
    correction_policy: FinalChainCorrectionPolicy,
    native_configuration_seed: crate::execution_configuration::NativeConfigurationSeed,
    storage: Arc<Storage>,
    block_gas_limit: rustaxa_types::FinalChainGas,
    genesis_timestamp: u64,
    /// Canonical concrete StateAPI root committed for period zero.
    genesis_state_root: ethereum_types::H256,
    /// Whether bootstrap must enforce the configured concrete genesis root.
    enforce_genesis_state_root: bool,
    accounts: Mutex<HashMap<[u8; 20], Account>>,
    genesis_vrf_keys: HashMap<[u8; 20], [u8; 32]>,
    dpos_eligibility_balance_threshold: DposTokenAmount,
    dpos_vote_eligibility_balance_step: DposTokenAmount,
    dpos_validator_maximum_stake: DposTokenAmount,
    dpos_minimum_deposit: DposTokenAmount,
    dpos_commission_change_delta: u16,
    dpos_commission_change_frequency: u32,
    dpos_delegation_delay: u64,
    dpos_delegation_locking_period: u64,
    dpos_cornus_period: FinalChainBlockNumber,
    dpos_cornus_delegation_locking_period: u64,
    dpos_phalaenopsis_period: FinalChainBlockNumber,
    dpos_cacti_period: FinalChainBlockNumber,
    dpos_cacti_delegation_locking_period: u64,
    /// DAG VDF sortition vote-count ceiling after the configured legacy
    /// total-vote-count compatibility boundary.
    ///
    /// New Rust-routed production blocks use this post-Magnolia ceiling. The
    /// boundary below remains explicit until the block proposer no longer needs
    /// to validate historical fixtures produced by legacy C++ code.
    dag_vdf_sortition_max_vote_count: u64,
    /// Exclusive period boundary below which legacy DAG VDF sortition uses the
    /// snapshot total eligible vote count.
    dag_vdf_sortition_total_vote_count_until_period: FinalChainBlockNumber,
    /// Hardfork and interval rules used by Rust rewards-stat planning during
    /// native finalization.
    rewards_config: FinalChainRewardsConfig,
    /// First period where Ficus-specific native DPoS serialization is active.
    ///
    /// `FinalChainBlockNumber::MAX` disables the rule for constructors that do
    /// not receive the production application configuration.
    ficus_activation_period: FinalChainBlockNumber,
    /// Mutable reward-stat interval cache used by native finalization.
    ///
    /// The runtime is loaded from persisted `BlockRewardsStats` rows on startup
    /// and replaced only after a finalized block and its rewards-cache mutation
    /// have committed successfully.
    rewards_stats_runtime: Mutex<FinalChainRewardsStatsRuntimeState>,
    #[cfg(feature = "synthetic-fixtures")]
    synthetic_legacy_distribution_orders: Mutex<BTreeMap<u64, Vec<u64>>>,
    #[cfg(feature = "synthetic-fixtures")]
    synthetic_batched_lifecycle: bool,
    /// Process-local Go-compatible slashing cleanup scheduler. Its timer is
    /// never serialized and advances only with its exact durable publication.
    reward_scheduler_runtime: Mutex<FinalChainRewardSchedulerRuntime>,
    /// Account snapshots keyed by finalized block number for proposal-period
    /// account reads. Missing accounts remain absent from each snapshot.
    account_snapshots: Mutex<HashMap<FinalChainBlockNumber, HashMap<[u8; 20], Account>>>,
    /// Highest finalized block whose account snapshot has been loaded into the
    /// latest account map. Latest account reads fail when this lags
    /// LAST_NUMBER, preventing restart paths from silently using genesis state.
    latest_account_snapshot_block: Mutex<FinalChainBlockNumber>,
    dpos_snapshots: Mutex<HashMap<FinalChainBlockNumber, DposSnapshot>>,
}

mod account_queries;
mod account_snapshot_codec;
mod aspen_supply;
mod chain_head;
mod chain_identity;
mod claim_membership;
mod cleanup_basis;
mod concrete_account_projection;
mod concrete_invocation;
mod concrete_projection;
mod concrete_replay_state;
mod concrete_storage_keys;
mod concrete_storage_projection;
mod concrete_storage_validation;
mod concrete_transaction_replay;
mod configuration;
mod delegation_encoding;
mod delegation_ledger;
mod delegation_mutations;
mod dpos_calldata;
mod dpos_eligibility;
mod dpos_mutation_dispatch;
mod dpos_queries;
mod dpos_snapshot_decoding;
mod dpos_snapshot_encoding;
mod dpos_snapshot_state;
mod execution_values;
mod genesis_preparation;
mod genesis_state;
mod initialization;
mod legacy_transaction_admission;
mod legacy_transaction_entry;
mod legacy_transactions;
mod minted_rewards;
mod native_abi;
mod native_call_dispatch;
mod native_calls;
mod native_event_logs;
mod native_finalization;
mod native_gas;
mod native_inputs;
mod native_result;
mod protocol_constants;
mod publication_audit;
mod publication_codec;
mod publication_commit;
mod publication_coordination;
mod publication_marker;
mod publication_recovery;
mod publication_reports;
mod receipt_encoding;
mod redelegation;
mod redelegation_current_nodes;
mod redelegation_preflight;
mod redelegation_source;
mod reward_accumulators;
mod reward_arithmetic;
mod reward_claims;
#[cfg(feature = "synthetic-fixtures")]
mod reward_diagnostics;
mod reward_state;
mod reward_statistics;
mod reward_stats_storage;
mod slashing_abi;
mod slashing_execution;
mod snapshot_amounts;
mod snapshot_loading;
mod snapshot_row_decoding;
mod snapshot_row_encoding;
mod undelegation_payload;
mod undelegation_rows;
mod undelegation_v1;
mod undelegation_v1_rows;
mod undelegation_v2;
mod validator_encoding;
mod validator_mutations;
mod validator_registration;
mod validator_rows;
use account_snapshot_codec::*;
use aspen_supply::*;
use claim_membership::*;
use cleanup_basis::*;
use concrete_account_projection::*;
use concrete_replay_state::*;
use concrete_storage_keys::*;
use concrete_storage_projection::*;
use concrete_storage_validation::*;
use delegation_ledger::*;
use dpos_calldata::*;
use dpos_snapshot_decoding::*;
use dpos_snapshot_encoding::*;
use dpos_snapshot_state::*;
use execution_values::*;
use genesis_state::*;
use native_abi::*;
use native_event_logs::*;
use native_gas::*;
use native_inputs::*;
use native_result::*;
use protocol_constants::*;
use publication_codec::*;
use publication_marker::*;
use publication_reports::*;
use receipt_encoding::*;
use reward_arithmetic::*;
#[cfg(feature = "synthetic-fixtures")]
use reward_diagnostics::*;
use reward_state::*;
use reward_stats_storage::*;
use slashing_abi::*;
use snapshot_amounts::*;
use snapshot_row_decoding::*;
use snapshot_row_encoding::*;
use undelegation_payload::*;
use undelegation_rows::*;
use undelegation_v1_rows::*;
use validator_registration::*;
use validator_rows::*;

pub(crate) use protocol_constants::{DPOS_CONTRACT_ADDRESS, SLASHING_CONTRACT_ADDRESS};
pub(crate) use publication_marker::{
    ExternalEvmPendingPublicationMarker, external_evm_pending_publication_marker,
};

#[cfg(test)]
mod concrete_projection_tests;
#[cfg(test)]
mod reset_semantic_row_tests;
#[cfg(test)]
mod tests;
