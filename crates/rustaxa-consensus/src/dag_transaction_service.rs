//! Native application ownership for the DAG, sortition, and transaction services.
//!
//! This module is the single supported Rust production composition for the DAG
//! cluster. It restores all sibling services from one storage owner before
//! publication and defines native access to the canonical
//! DAG-then-sortition-then-transaction lock domains. Bridge code may temporarily borrow the typed guards exposed here
//! while FFI-shaped task methods move into native owners; no guard may cross CXX
//! or an external executor boundary.

use crate::dag::service::{
    DagAddBlockPreparedTransaction, DagAddBlockSession, DagAddBlockStoredPlan,
    DagProposerAddBlockReport, DagProposerFinalChainFactsPreparation,
    DagProposerFinalChainFactsSnapshot, DagProposerSessionBeginInput, DagProposerSessionStep,
    DagProposerSigningReport, DagProposerTransactionObservation, DagProposerVdfProofReport,
    DagProposerVrfReport, DagRuntimeNonFinalizedSyncPayload, DagService, DagServiceConfig,
    DagServiceGuard, DagVerifyBlockAuthorizationPreparation, DagVerifyBlockAuthorizationSnapshot,
    DagVerifyBlockGasReport, DagVerifyBlockSessionInput, DagVerifyBlockSessionStep,
};
use crate::dag::{
    DAG_VERIFY_DPOS_STATUS_NOT_CHECKED, DagBlockStorageLookup, DagDposAuthorizationFacts,
    DagHashStorageLookup, DagNonFinalizedSyncStoragePayload, DagPersistenceCounters,
    DagPivotTipsValidation, DagSyncBlockRlp, DagTransactionStorageLookup,
    dag_block_transaction_hashes, dag_manager_block_from_rlp, plan_non_finalized_transaction_query,
    verify_decoded_block_sortition,
};
use crate::final_chain::FinalChain;
use crate::sortition::{
    PeriodEfficiencyCounts, SortitionConfig, SortitionParamsChange, SortitionService,
    SortitionServiceGuard, calculate_dag_efficiency,
};
use crate::transaction::manager::TransactionManagerVerifyTransactionFact;
use crate::transaction::packing::{TransactionPackingEstimate, TransactionPackingOwner};
use crate::transaction::queue::TransactionQueueEntry;
use crate::transaction::service::{
    DagTransactionSaveInput, TransactionService, TransactionServiceAccountNonceFact,
    TransactionServiceAdmissionReport, TransactionServiceConfig, TransactionServiceEstimateRequest,
    TransactionServiceFinalChainAdmissionFact, TransactionServiceFinalizedFilterRequest,
    TransactionServiceFinalizedStatusReport, TransactionServiceGuard, TransactionServicePayload,
    TransactionServiceProposerPackFinalized, TransactionServiceProposerPackPrepared,
    TransactionServiceTransactionView, TransactionServiceTransactionViewPlan,
    TransactionServiceTransactionViewRequest, TransactionServiceValidatedAdmissionFact,
    TransactionServiceVerifyNotFinalizedFact, TransactionServiceVerifyNotFinalizedOutcome,
    append_prepared_dag_transactions, prepare_dag_transaction_publication,
    prepare_dag_transactions, publish_dag_transactions,
    remove_non_finalized_sidecars_after_dag_commit,
};
use anyhow::{Context, Result, ensure};
use ethereum_types::{H160, H256, U256};
use rustaxa_storage::{Storage, StorageWriteBatch};
use rustaxa_types::LegacyTransactionEnvelope;
use rustaxa_types::codec::rlp::dag::DagBlockRlp;
use rustaxa_types::dag::DagBlock;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Immutable configuration for the native DAG application root.
///
/// Construction restores transaction state first, DAG state second, and
/// sortition state last. This preserves the production startup error precedence
/// while publishing no partially constructed root.
#[derive(Clone, Debug)]
pub struct DagTransactionServiceConfig {
    /// Native transaction runtime configuration.
    pub transaction: TransactionServiceConfig,
    /// Native DAG runtime configuration.
    pub dag: DagServiceConfig,
    /// Native sortition runtime configuration.
    pub sortition: SortitionConfig,
}

/// Native application root for DAG, sortition, and transaction consensus state.
///
/// Every sibling receives the same `Arc<Storage>`. The root owns construction,
/// restoration, lifetime, and cross-domain lock domains. Its lock accessors are
/// a Rust-only application-composition boundary and never expose raw mutexes or
/// guards through CXX.
///
/// ```compile_fail
/// use rustaxa_consensus::pbft_execution_inputs::PbftCandidateInputs;
/// fn cannot_construct() { let _ = PbftCandidateInputs {}; }
/// ```
pub struct DagTransactionService {
    transaction: TransactionService,
    dag: DagService,
    sortition: SortitionService,
    vdf_proofs: verification_vdf::ProofCache,
    proposal_metrics: std::sync::OnceLock<proposal_metrics::DagProposalCounters>,
}

mod add_block;
#[cfg(test)]
/// Proof attribution for test assertions.
#[path = "dag_transaction_service/verification_vdf/benchmark.rs"]
pub mod benchmark_dag_proof;
mod candidate;
mod finalization;
mod proposal_metrics;
mod proposer;
mod proposer_pack;
mod queries;
mod transaction;
mod transaction_queue;
mod verification;
mod verification_vdf;

pub(crate) use add_block::DecodedDagTransaction;
use add_block::keccak256_bytes;
pub use add_block::{
    DagAddBlockAccountNonceFact, DagAddBlockCompletion, DagAddBlockPrepareRequest,
    DagAddBlockTransactionPayload,
};
pub use finalization::{
    DagTransactionSortitionFinalizationCommitRequest, DagTransactionSortitionFinalizationRequest,
};
pub(crate) use proposal_metrics::DagProposalOutcome;
pub use proposal_metrics::{DagMetricsSnapshot, DagProposalCounts};
pub use proposer_pack::DagProposerPackPrepareRequest;
pub use queries::{
    DagAnchors, DagGhostPathRoot, DagGraphView, DagLevelHashes, DagNonFinalizedIndex,
    DagNonFinalizedSummary, DagRuntimeStatus,
};
pub(crate) use transaction::{PublicTransactionFinalChainFacts, PublicTransactionRules};
pub use transaction::{
    PublicTransactionSubmissionReport, PublicTransactionSubmissionRequest,
    TransactionGossipAccount, TransactionGossipEntry, TransactionPoolStatus,
};
#[cfg(test)]
use verification::DagVerifyBlockAuthorizationRequest;
pub use verification::{
    DagVerifyBlockTransactionCompletionReport, DagVerifyBlockTransactionPreparation,
    DagVerifyBlockVdfRequest,
};

impl DagTransactionService {
    /// Restores all sibling services and publishes one coherent application root.
    ///
    /// Transaction restoration runs before DAG restoration, which runs before
    /// sortition restoration. Any validation, decoding, or storage error returns
    /// without publishing the root. The shared storage owner is cloned only into
    /// the native sibling services.
    pub fn restore(storage: Arc<Storage>, config: DagTransactionServiceConfig) -> Result<Self> {
        let transaction = TransactionService::restore(storage.clone(), config.transaction)?;
        let dag = DagService::restore(storage.clone(), config.dag)?;
        let sortition = SortitionService::restore(config.sortition, storage)?;
        Ok(Self {
            transaction,
            dag,
            sortition,
            vdf_proofs: Default::default(),
            proposal_metrics: Default::default(),
        })
    }

    /// Restores all siblings without publishing the initial proposal-period mapping.
    ///
    /// This crate-private constructor lets [`crate::consensus_application::ConsensusApplication`]
    /// defer the only DAG startup write until PBFT restoration has also succeeded.
    pub(crate) fn restore_deferred_mapping(
        storage: Arc<Storage>,
        config: DagTransactionServiceConfig,
    ) -> Result<(Self, u64)> {
        let max_levels_per_period = config.dag.max_levels_per_period;
        let transaction = TransactionService::restore(storage.clone(), config.transaction)?;
        let dag = DagService::restore_deferred_mapping(storage.clone(), config.dag)?;
        let sortition = SortitionService::restore(config.sortition, storage)?;
        Ok((
            Self {
                transaction,
                dag,
                sortition,
                vdf_proofs: Default::default(),
                proposal_metrics: Default::default(),
            },
            max_levels_per_period,
        ))
    }

    /// Publishes the deferred DAG startup mapping after all root siblings restore.
    pub(crate) fn complete_restore_mapping(&self, max_levels_per_period: u64) -> Result<bool> {
        self.dag.complete_restore_mapping(max_levels_per_period)
    }

    /// Locks the transaction sibling for one short-lived native task.
    ///
    /// Coupled tasks must use [`Self::lock_dag_and_transaction`] or explicitly
    /// acquire DAG and sortition first. The guard must not cross an external
    /// executor, callback, thread handoff, asynchronous boundary, or CXX return.
    #[doc(hidden)]
    pub fn lock_transaction(&self) -> Result<TransactionServiceGuard<'_>> {
        self.transaction.lock()
    }

    /// Locks the DAG sibling for one short-lived native task.
    ///
    /// This is the first lock in every coupled operation. The guard must not
    /// cross an external executor, callback, sleep, thread handoff, asynchronous
    /// boundary, or CXX return.
    #[doc(hidden)]
    pub(crate) fn lock_dag(&self) -> Result<DagServiceGuard<'_>> {
        self.dag.lock()
    }

    /// Locks the sortition sibling for one short-lived native task.
    ///
    /// Coupled tasks acquire this only after DAG and before transaction. A
    /// standalone sortition task may acquire it directly.
    #[doc(hidden)]
    pub fn lock_sortition(&self) -> Result<SortitionServiceGuard<'_>> {
        self.sortition.lock()
    }

    /// Locks DAG and transaction state in their canonical relative order.
    ///
    /// Sortition is not part of this operation. A three-domain operation must
    /// acquire sortition between these two locks. If transaction locking fails,
    /// the DAG guard is dropped with the returned error.
    #[doc(hidden)]
    pub(crate) fn lock_dag_and_transaction(
        &self,
    ) -> Result<(DagServiceGuard<'_>, TransactionServiceGuard<'_>)> {
        let dag = self.dag.lock()?;
        let transaction = self.transaction.lock()?;
        Ok((dag, transaction))
    }
}

#[cfg(test)]
pub(crate) mod tests;
