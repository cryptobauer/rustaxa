//! Native lifetime and composition root for Rust-enabled consensus.
//!
//! The application restores the PBFT and DAG/transaction/sortition graphs over
//! one storage owner and publishes them only as one coherent root. The bridge
//! may invoke task-family operations through this root, but CXX never receives
//! a separately constructible service or a service accessor.

#[cfg(feature = "packet_pipeline_bench")]
/// Application gate timings for the native packet benchmark.
pub mod benchmark_gate;
#[cfg(feature = "packet_pipeline_bench")]
pub mod benchmark_tx;
#[cfg(test)]
mod execution_predecessor;
pub(crate) mod production_application;

mod bootstrap;
mod dag_ingress;
mod dag_sync_ingress;
mod genesis_dpos_config;
mod storage_conformance;
#[cfg(test)]
mod test_bootstrap;
mod transaction_ingress;
#[cfg(feature = "packet_pipeline_bench")]
pub use transaction_ingress::TransactionVerificationCacheStats;

pub use bootstrap::ConsensusApplicationBootstrap;
use rustaxa_types::concrete_lifecycle::concrete_chain_config_identity;
#[cfg(test)]
pub(crate) use test_bootstrap::consensus_application_test_bootstrap;

#[cfg(test)]
use test_bootstrap::deterministic_test_config;

use crate::consensus_application_runtime::{
    ConsensusApplicationRuntime, ConsensusExecutionPort, ConsensusProcessPort, ConsensusRunExit,
    ConsensusSigningPort, ConsensusTransportPort, OwnedDagGasOrigin, OwnedDagGasRequest,
    SigningIdentity,
};
use crate::dag_service::{DagVerifyBlockGasReport, DagVerifyBlockSessionInput};
use crate::dag_transaction_service::{
    DagAddBlockAccountNonceFact, DagAddBlockCompletion, DagAddBlockPrepareRequest,
    DagAddBlockTransactionPayload, DagTransactionService, DagTransactionServiceConfig,
    DagVerifyBlockTransactionCompletionReport, DagVerifyBlockVdfRequest,
    PublicTransactionFinalChainFacts, PublicTransactionSubmissionReport,
    PublicTransactionSubmissionRequest,
};
use crate::final_chain::FinalChain;
use crate::pbft_service::{PbftService, PbftServiceConfig};
use crate::transaction_manager::{
    TransactionManagerVerifyTransactionFact, TransactionManagerVerifyTransactionStatus,
    plan_verify_transaction,
};
use crate::transaction_queue::TransactionQueueInsertStatus;
use anyhow::{Context, Result, bail, ensure};
use ethereum_types::{H256, U256};
use rlp::{Rlp, RlpStream};
use rustaxa_storage::{Config, StatusField, Storage};
use rustaxa_types::LegacyTransactionEnvelope;
use rustaxa_types::codec::rlp::final_chain::StoredBlockHeaderRlp;
use rustaxa_types::{
    FinalChainGas, FinalChainRewardsConfig, GenesisAccount, GenesisDposConfig, GenesisValidator,
    StoredFinalChainBlockHeader,
};
use std::path::PathBuf;
use std::sync::Arc;

/// Immutable configuration for one complete native consensus application.
///
/// Both sibling configurations are required. There are no capability flags or
/// partial construction paths; restoration errors prevent root publication.
#[derive(Clone, Debug)]
pub struct ConsensusApplicationConfig {
    /// Maximum gas for a signed transaction admitted by the historical application.
    pub maximum_transaction_gas: u64,
    /// Configuration for transaction, DAG, and sortition ownership.
    pub dag_transaction: DagTransactionServiceConfig,
    /// Configuration for PBFT, vote, pillar, slashing, and network ownership.
    pub pbft: PbftServiceConfig,
    /// Public identities for host-held signing keys, in stable wallet-index order.
    pub signing_identities: Vec<SigningIdentity>,
    /// Interruptible daemon polling interval used when no wallet is eligible.
    pub polling_interval_ms: u64,
    /// Native DAG proposer policy shared by configured public signing identities.
    pub dag_proposer: DagProposerConfig,
}

/// Production DAG proposer scheduler policy.
///
/// Wallet addresses and VRF public keys come from `signing_identities`; the
/// native bootstrap deterministically derives legacy retry budgets and shards.
/// Constants that are protocol/node policy remain native rather than being
/// duplicated in CXX. Gas limits and configured shard count are explicit
/// dynamic inputs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DagProposerConfig {
    pub total_transaction_shards: u16,
    /// Node-local cap applied to the active protocol DAG gas limit.
    pub proposal_dag_gas_limit: u64,
    /// Pre-Cornus maximum gas for one DAG block.
    pub default_dag_gas_limit: u64,
    /// Pre-Cornus maximum gas for one PBFT period.
    pub default_pbft_gas_limit: u64,
    /// First proposal period governed by Cornus gas limits.
    pub cornus_activation_period: u64,
    /// Cornus maximum gas for one DAG block.
    pub cornus_dag_gas_limit: u64,
    /// Cornus maximum gas for one PBFT period.
    pub cornus_pbft_gas_limit: u64,
}

impl DagProposerConfig {
    /// Returns canonical DAG/PBFT limits for `proposal_period`.
    ///
    /// Cornus activates inclusively. The proposer weight limit additionally
    /// respects the node-local proposal cap without changing verification.
    pub(crate) const fn gas_limits(self, proposal_period: u64) -> (u64, u64) {
        if proposal_period >= self.cornus_activation_period {
            (self.cornus_dag_gas_limit, self.cornus_pbft_gas_limit)
        } else {
            (self.default_dag_gas_limit, self.default_pbft_gas_limit)
        }
    }

    pub(crate) const fn proposal_weight_limit(self, proposal_period: u64) -> u64 {
        let (dag_gas_limit, _) = self.gas_limits(proposal_period);
        if self.proposal_dag_gas_limit < dag_gas_limit {
            self.proposal_dag_gas_limit
        } else {
            dag_gas_limit
        }
    }
}

/// Immutable native FinalChain construction input owned by application bootstrap.
///
/// The values are consumed exactly once to construct the FinalChain sibling over
/// the bootstrap's shared storage. Genesis accounts and validators are domain
/// inputs rather than bridge carriers, and constructor validation errors prevent
/// publication of the application root.
#[derive(Clone, Debug)]
pub struct ConsensusFinalChainConfig {
    /// Maximum gas available to one finalized block.
    pub block_gas_limit: FinalChainGas,
    /// Timestamp used when materializing the genesis FinalChain header.
    pub genesis_timestamp: u64,
    /// Period in the StateAPI descriptor observed at application bootstrap.
    pub state_api_committed_period: u64,
    /// Root in the StateAPI descriptor observed at application bootstrap.
    pub state_api_committed_root: H256,
    /// Configured bridge contract consulted by native system-transaction policy.
    pub bridge_contract_address: [u8; 20],
    /// Effective genesis account balances after configured delegations.
    pub genesis_accounts: Vec<GenesisAccount>,
    /// Validators and delegation ledgers used to seed native DPoS state.
    pub genesis_validators: Vec<GenesisValidator>,
    /// DPoS eligibility and delegation policy at genesis.
    pub genesis_dpos: GenesisDposConfig,
    /// Rewards, hardfork, supply, and locking policy for native finalization.
    pub rewards: FinalChainRewardsConfig,
}

/// Current durable policy for FinalChain headers backed by concrete StateAPI roots.
const FINAL_CHAIN_CONCRETE_ROOT_POLICY_V1: u64 = 1;

/// Native Rust-enabled consensus composition and lifetime owner.
///
/// The fields are private and share one `Arc<Storage>`. DAG initialization is
/// prepared without durable mutation, PBFT is then restored, and only then is
/// the initial proposal-period mapping published. Consequently a late sibling
/// error returns no root and leaves no initial DAG proposal-period mapping. Other
/// idempotent restoration defaults may already be durable; atomicity here is the
/// publication of the live root, not transactional rollback of bootstrap rows.
pub struct ConsensusApplication {
    composition: production_application::ApplicationComposition,
    execution_configuration:
        std::result::Result<crate::ExecutionConfiguration, crate::ConfigurationUnavailable>,
    storage: Arc<Storage>,
    final_chain: Arc<FinalChain>,
    pbft: Arc<PbftService>,
    dag_transaction: Arc<DagTransactionService>,
    runtime: Arc<ConsensusApplicationRuntime>,
    ingress: Arc<ConsensusIngressService>,
    network_api: Arc<crate::ConsensusNetworkApi>,
}

/// Shared native owner for DAG/transaction admission that requires runtime,
/// FinalChain, and DAG siblings together.
///
/// The application root and its network API retain this one service. It owns
/// no transport state and exposes only canonical admission operations with an
/// exact execution leaf borrowed for the duration of each call.
pub(crate) struct ConsensusIngressService {
    transaction_policy: transaction_ingress::TransactionAdmissionPolicy,
    transaction_verification_cache: transaction_ingress::TransactionVerificationCache,
    composition: production_application::ApplicationComposition,
    final_chain: Arc<FinalChain>,
    dag_transaction: Arc<DagTransactionService>,
    runtime: Arc<ConsensusApplicationRuntime>,
}

/// Coherent hot PBFT status returned without exposing manager state or guards.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ConsensusLiveStatus {
    pub period: u64,
    pub round: u64,
    pub step: u64,
    pub finalized_chain_size: u64,
    pub syncing_period: u64,
    pub sync_queue_size: u64,
}

/// Cold diagnostic DPoS vote totals for configured public signing identities.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ConsensusVoteStatus {
    pub current_node_votes: Option<u64>,
    pub total_eligible_votes: Option<u64>,
}

/// One ordered observation from the versioned production-root storage conformance scenario.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StorageConformanceObservation {
    pub key: String,
    pub value: String,
}

/// Canonical transaction-gossip admission entering the application once.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransactionPacketIngressRequest {
    /// Public admission policy plus the exact canonical packet transaction.
    pub submission: PublicTransactionSubmissionRequest,
    /// Stable transport peer identity used only by the caller's effect executor.
    pub peer_id: [u8; 64],
}

/// Native transaction-ingress decision and named leaf effects.
///
/// Observer and gossip effects are emitted only for a newly inserted canonical
/// transaction. Known/finalized/rejected packets remain successful operation
/// reports with both effects false.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransactionPacketIngressReport {
    pub submission: PublicTransactionSubmissionReport,
    pub peer_id: [u8; 64],
    pub observe_transaction: bool,
    pub transaction_rlp: Vec<u8>,
}

/// Canonical DAG block plus transaction payloads entering native admission once.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DagBlockIngressRequest {
    pub block_rlp: Vec<u8>,
    pub transaction_rlps: Vec<Vec<u8>>,
    pub proposed: bool,
}

/// Observed graph facts for a committed DAG block.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DagBlockObservation {
    pub hash: [u8; 32],
    pub level: u64,
    pub author: [u8; 20],
    pub pivot: [u8; 32],
    pub tips: Vec<H256>,
    pub omitted_tips: usize,
    pub transaction_count: usize,
}

impl DagBlockObservation {
    pub const TIP_LIMIT: usize = 16;
}

/// Work performed during the admission of a sampled DAG packet.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DagIngressStage {
    PacketDecode,
    SyncTransactionValidation,
    SyncTransactionSelection,
    BlockDecode,
    Precheck,
    TransactionResolution,
    ProposerAuthorization,
    VdfVerification,
    GasChecks,
    DurablePublication,
    PublicationPrepare,
    PublicationAccountNonces,
    PublicationCommit,
}

/// Decision made at one DAG ingress stage.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DagIngressDecision {
    Decoded,
    Passed,
    Committed,
    Duplicate,
    Rejected,
    Malformed,
    HandlerError,
}

/// A cryptographic check reached during DAG ingress.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DagIngressCryptoStage {
    SignatureRecovery,
    VrfVerification,
    VdfVerification,
}

/// Records DAG ingress stages on the capture for the current packet.
#[doc(hidden)]
pub trait DagIngressTrace {
    fn start(&mut self, stage: DagIngressStage) -> Option<usize>;
    fn finish(&mut self, stage: usize, decision: DagIngressDecision);
    fn observe_block(&mut self, _hash: H256, _transactions: &[H256]) {}
    fn observe_transaction(&mut self, _hash: H256) {}
    fn observe_transaction_resolution(&mut self, _views: usize, _attached: usize, _native: usize) {}
    fn observe_publication_account_requests(&mut self, _members: usize, _concrete: usize) {}
    fn observe_native_transaction_decode(&mut self, _cache_hit: bool) {}
    fn observe_proof_cache(&mut self, _cache_hit: bool) {}
    fn observe_crypto(
        &mut self,
        _stage: DagIngressCryptoStage,
        _started: std::time::Instant,
        _elapsed: std::time::Duration,
        _passed: bool,
    ) {
    }
}

pub(crate) fn observe_dag_ingress<T>(
    trace: &mut Option<&mut dyn DagIngressTrace>,
    stage: DagIngressStage,
    operation: impl FnOnce() -> Result<T>,
    decision: impl FnOnce(&T) -> DagIngressDecision,
) -> Result<T> {
    observe_dag_ingress_with_trace(trace, stage, |_| operation(), decision)
}

pub(crate) fn observe_dag_ingress_with_trace<T>(
    trace: &mut Option<&mut dyn DagIngressTrace>,
    stage: DagIngressStage,
    operation: impl FnOnce(&mut Option<&mut dyn DagIngressTrace>) -> Result<T>,
    decision: impl FnOnce(&T) -> DagIngressDecision,
) -> Result<T> {
    let stage = trace.as_mut().and_then(|trace| trace.start(stage));
    let result = operation(trace);
    if let Some((stage, trace)) = stage.zip(trace.as_mut()) {
        let decision = match &result {
            Ok(value) => decision(value),
            Err(_) => DagIngressDecision::HandlerError,
        };
        trace.finish(stage, decision);
    }
    result
}

/// Terminal DAG admission and exact public/transport leaf selection.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DagBlockIngressReport {
    pub block_hash: H256,
    /// Decoded DAG level used only for compact peer-progress bookkeeping.
    pub block_level: u64,
    pub accepted: bool,
    pub duplicate: bool,
    pub reject_code: u32,
    /// Exact missing pivot or tip hashes from the admission decision.
    pub missing_dag_references: Vec<H256>,
    pub observe_block: bool,
    pub observation: Option<DagBlockObservation>,
    pub gossip_block: bool,
    pub block_rlp: Vec<u8>,
}

/// Ordered canonical DAG-sync bundle admitted by one application operation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DagSyncIngressRequest {
    pub transactions: Vec<TransactionPacketIngressRequest>,
    pub blocks: Vec<DagBlockIngressRequest>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DagSyncIngressReport {
    pub transactions: Vec<TransactionPacketIngressReport>,
    pub blocks: Vec<DagBlockIngressReport>,
    pub accepted: bool,
}

impl ConsensusApplication {
    /// Reads the immutable identity captured from this application's actual
    /// constructor inputs. Unavailable evidence does not invalidate a candidate
    /// or change historical startup. This identity grants no voting authority.
    pub fn execution_configuration(
        &self,
    ) -> std::result::Result<&crate::ExecutionConfiguration, &crate::ConfigurationUnavailable> {
        self.execution_configuration.as_ref()
    }

    /// Executes one atomic, root-owned light-history pruning task.
    ///
    /// Exact exclusive cutoffs are validated by storage. The operation exposes no storage handle and is idempotent
    /// for repeated requests with the same policy.
    pub fn prune_light_history(
        &self,
        request: rustaxa_storage::LightHistoryPruneRequest,
    ) -> Result<rustaxa_storage::LightHistoryPruneReport> {
        self.storage.prune_light_history(request)
    }

    /// Admits one canonical network transaction through the shared ingress owner.
    pub fn ingest_transaction_packet(
        &self,
        request: TransactionPacketIngressRequest,
    ) -> Result<TransactionPacketIngressReport> {
        self.ingress.ingest_transaction_packet(request)
    }

    /// Verifies and publishes one canonical network DAG block.
    pub fn ingest_dag_block_packet<E: ConsensusExecutionPort>(
        &self,
        request: DagBlockIngressRequest,
        execution: &E,
    ) -> Result<DagBlockIngressReport> {
        self.ingress.ingest_dag_block_packet(request, execution)
    }

    /// Admits one canonical DAG-sync packet with sequential partial commits.
    pub fn ingest_dag_sync_packet<E: ConsensusExecutionPort>(
        &self,
        request: DagSyncIngressRequest,
        execution: &E,
    ) -> Result<DagSyncIngressReport> {
        self.ingress.ingest_dag_sync_packet(request, execution)
    }

    /// Submits canonical public bytes through the native FinalChain owner.
    pub fn submit_public_transaction_from_native_state(
        &self,
        transaction_rlp: Vec<u8>,
    ) -> Result<PublicTransactionSubmissionReport> {
        self.ingress
            .submit_public_transaction_from_native_state(transaction_rlp)
    }
}

impl ConsensusApplication {
    /// Returns one coherent application-root PBFT/queue status snapshot.
    pub fn consensus_live_status(&self) -> Result<ConsensusLiveStatus> {
        let status = self.pbft.application_status_snapshot()?;
        Ok(ConsensusLiveStatus {
            period: status.period,
            round: status.round,
            step: status.step,
            finalized_chain_size: status.finalized_chain_size,
            syncing_period: status.syncing_period,
            sync_queue_size: status.sync_queue_size,
        })
    }

    /// Computes local and total eligible vote diagnostics at the finalized head.
    pub fn consensus_vote_status(&self) -> Result<ConsensusVoteStatus> {
        let period = self.pbft.pbft_chain_head().size;
        let addresses: Vec<_> = self
            .runtime
            .signing_identities()
            .iter()
            .map(|identity| identity.address)
            .collect();
        let total_eligible_votes = self
            .final_chain
            .pbft_dpos_eligible_total_vote_count(period)?;
        let current_node_votes = self
            .final_chain
            .pbft_dpos_eligible_wallet_vote_counts(period, &addresses)?
            .map(|votes| votes.into_iter().map(|vote| vote.vote_count).sum());
        Ok(ConsensusVoteStatus {
            current_node_votes,
            total_eligible_votes,
        })
    }
    /// Creates the read-only client API bound to this application's storage and live PBFT owner.
    ///
    /// The returned API extends the lifetime of existing root-owned services;
    /// it cannot construct or mutate a competing consensus runtime. Live
    /// network-sync snapshots are read through the PBFT-owned network sibling,
    /// so public clients never receive a network-service handle.
    #[doc(hidden)]
    pub fn query_api(&self) -> crate::ConsensusQueryApi {
        crate::ConsensusQueryApi::new_live_composed(
            Arc::clone(&self.storage),
            Arc::clone(&self.pbft),
            Arc::clone(&self.final_chain),
            Arc::clone(&self.dag_transaction),
            self.composition.clone(),
        )
    }

    /// Clones the network client bound to this application.
    pub fn network_api(&self) -> Arc<crate::ConsensusNetworkApi> {
        Arc::clone(&self.network_api)
    }
}

#[cfg(test)]
mod tests;
