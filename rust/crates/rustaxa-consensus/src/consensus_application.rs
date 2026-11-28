//! Native lifetime and composition root for Rust-enabled consensus.
//!
//! The application restores the PBFT and DAG/transaction/sortition graphs over
//! one storage owner and publishes them only as one coherent root. The bridge
//! may invoke task-family operations through this root, but CXX never receives
//! a separately constructible service or a service accessor.

#[allow(dead_code)]
mod execution_predecessor;
pub(crate) mod production_application;

mod bootstrap;
mod dag_ingress;
mod dag_sync_ingress;
mod storage_conformance;
mod test_bootstrap;
mod transaction_ingress;

pub use bootstrap::ConsensusApplicationBootstrap;
use bootstrap::concrete_chain_config_identity;
pub use test_bootstrap::consensus_application_test_bootstrap;

#[cfg(test)]
use test_bootstrap::deterministic_test_config;

use crate::consensus_application_runtime::{
    ConsensusApplicationRuntime, ConsensusExecutionPort, ConsensusProcessPort, ConsensusRunExit,
    ConsensusSigningPort, ConsensusTransportPort, OwnedDagGasOrigin, OwnedDagGasRequest,
    SigningIdentity,
};
use crate::dag_service::{DagServiceConfig, DagVerifyBlockGasReport, DagVerifyBlockSessionInput};
use crate::dag_transaction_service::{
    DagAddBlockAccountNonceFact, DagAddBlockCompletion, DagAddBlockPrepareRequest,
    DagAddBlockTransactionPayload, DagTransactionService, DagTransactionServiceConfig,
    DagVerifyBlockTransactionCompletionReport, DagVerifyBlockVdfRequest,
    PublicTransactionFinalChainFacts, PublicTransactionSubmissionReport,
    PublicTransactionSubmissionRequest,
};
use crate::final_chain::FinalChain;
use crate::gas_pricer::GasPricerConfig;
use crate::pbft_service::{PbftService, PbftServiceConfig};
use crate::sortition::{SortitionConfig, SortitionParams, VdfParams, VrfParams};
use crate::transaction_manager::{
    TransactionManagerVerifyTransactionFact, TransactionManagerVerifyTransactionStatus,
    plan_verify_transaction,
};
use crate::transaction_queue::TransactionQueueInsertStatus;
use crate::transaction_service::TransactionServiceConfig;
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
use std::ops::Deref;
use std::path::PathBuf;
use std::sync::Arc;

/// Immutable configuration for one complete native consensus application.
///
/// Both sibling configurations are required. There are no capability flags or
/// partial construction paths; restoration errors prevent root publication.
#[derive(Clone, Debug)]
pub struct ConsensusApplicationConfig {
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

/// Terminal DAG admission and exact public/transport leaf selection.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DagBlockIngressReport {
    pub block_hash: H256,
    /// Decoded DAG level used only for compact peer-progress bookkeeping.
    pub block_level: u64,
    pub accepted: bool,
    pub duplicate: bool,
    pub reject_code: u32,
    pub observe_block: bool,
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
        request: PublicTransactionSubmissionRequest,
    ) -> Result<PublicTransactionSubmissionReport> {
        self.ingress
            .submit_public_transaction_from_native_state(request)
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
    pub fn consensus_query_api_for_bridge(&self) -> crate::ConsensusQueryApi {
        crate::ConsensusQueryApi::new_live_composed(
            Arc::clone(&self.storage),
            Arc::clone(&self.pbft),
            Arc::clone(&self.final_chain),
            Arc::clone(&self.dag_transaction),
            self.composition.clone(),
        )
    }

    /// Runs the restartable native consensus daemon on the calling thread.
    pub fn run_consensus<P, S, T, E, O>(
        &self,
        process: &P,
        signer: &S,
        transport: &T,
        evm: &E,
        observer: &O,
    ) -> Result<ConsensusRunExit>
    where
        P: ConsensusProcessPort,
        S: ConsensusSigningPort,
        T: ConsensusTransportPort,
        E: ConsensusExecutionPort,
        O: crate::ConsensusObserverPort,
    {
        self.runtime.run(
            crate::ConsensusRuntimeServices {
                pbft: self.pbft.as_ref(),
                dag: self.dag_transaction.as_ref(),
                final_chain: self.final_chain.as_ref(),
            },
            process,
            signer,
            transport,
            evm,
            observer,
        )
    }

    /// Executes one operation-shaped FinalChain task through the native root.
    ///
    /// This entrypoint is used by focused fixtures and non-daemon callers. It
    /// shares the same private session coordinator and exact concrete-EVM
    /// leaves as live PBFT finalization.
    pub fn finalize_with_external_evm<E: ConsensusExecutionPort>(
        &self,
        request: crate::EvmFinalizationRequest,
        evm: &E,
    ) -> Result<crate::FinalChainApplicationExecutionReport> {
        self.runtime.execute_final_chain_task(
            self.pbft.as_ref(),
            self.final_chain.as_ref(),
            request,
            evm,
        )
    }

    /// Borrows the application-owned FinalChain for thin Rust bridge dispatch.
    ///
    /// This accessor is not exported through CXX. External-EVM and query
    /// adapters may invoke exact native operations while the opaque application
    /// root retains lifetime and construction authority.
    #[doc(hidden)]
    pub fn final_chain_for_bridge(&self) -> &FinalChain {
        self.final_chain.as_ref()
    }

    /// Returns the sole application-constructed network client for thin CXX dispatch.
    ///
    /// The clone shares one bound native API and exposes no private sibling or
    /// service getter. It exists only to extend the application client's
    /// lifetime across the opaque CXX transport adapter.
    #[doc(hidden)]
    pub fn consensus_network_api_for_bridge(&self) -> Arc<crate::ConsensusNetworkApi> {
        Arc::clone(&self.network_api)
    }
}

/// Temporary Rust-only PBFT dispatch compatibility for bridge migration.
///
/// CXX sees only the opaque application root and cannot retrieve or construct
/// the PBFT owner. This implementation disappears as the remaining PBFT facade
/// calls become operation-shaped application tasks.
impl Deref for ConsensusApplication {
    type Target = PbftService;

    fn deref(&self) -> &Self::Target {
        self.pbft.as_ref()
    }
}

#[cfg(test)]
mod tests;
