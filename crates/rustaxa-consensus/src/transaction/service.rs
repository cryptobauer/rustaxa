//! Restores the transaction queue, serves bounded reads, and coordinates admission, packing, and durable finalization.

use crate::gas_pricer::{GasPriceOracle, GasPricerConfig};
use crate::transaction::manager::{
    DagTransactionSaveFact, FinalizedTransactionFilterFact, FinalizedTransactionFilterPlan,
    FinalizedTransactionStatusFact, FinalizedTransactionStatusPlan,
    TransactionManagerInsertTransactionFact, TransactionManagerInsertTransactionStatus,
    TransactionManagerKnownFact, TransactionManagerSidecar, TransactionManagerSidecarRecoveryEntry,
    TransactionManagerValidatedInsertFact, TransactionManagerVerifyTransactionFact,
    TransactionManagerVerifyTransactionStatus, VerifyNotFinalizedTransactionFact,
    plan_exclude_finalized_transactions, plan_finalized_transactions_status,
    plan_insert_transaction, plan_transactions_from_dag_block, plan_validated_insert,
    plan_verify_not_finalized_transactions, plan_verify_transaction,
};
use crate::transaction::packing::{
    TransactionPackingCandidate, TransactionPackingEffect, TransactionPackingEstimate,
    TransactionPackingEstimateRequest, TransactionPackingOwner, TransactionPackingRequest,
    TransactionPackingSelection, TransactionPackingService,
};
use crate::transaction::queue::{
    TransactionQueue, TransactionQueueDemoteStatus, TransactionQueueEntry,
    TransactionQueueInsertStatus,
};
use crate::transaction::storage::{
    NonFinalizedTransactionStoragePayload, STORED_TRANSACTION_SOURCE_FINALIZED_REGULAR,
    STORED_TRANSACTION_SOURCE_FINALIZED_SYSTEM, STORED_TRANSACTION_SOURCE_MISSING,
    STORED_TRANSACTION_SOURCE_PENDING, StoredTransactionLookupRequest,
    append_non_finalized_transactions_to_batch, load_non_finalized_recovery_entries,
    load_stored_transactions, remove_non_finalized_transactions, save_transaction_count,
    transaction_finalized,
};
use anyhow::{Context, Result, anyhow, ensure};
use ethereum_types::{H160, H256, U256};
use rlp::Rlp;
use rustaxa_storage::StorageWriteBatch;
use rustaxa_storage::{StatusField, Storage};
use rustaxa_types::LegacyTransactionEnvelope;
use rustaxa_types::keccak256;
use std::collections::HashMap;
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

mod admission;
mod dag_storage;
mod finalization;
mod gas;
mod owner;
mod packing;
mod recovery;
mod storage_views;
#[cfg(test)]
mod tests;
mod views;

pub use admission::*;
pub use dag_storage::*;
pub use finalization::*;
use gas::transaction_estimate_request;
pub use gas::*;
pub use packing::*;
use storage_views::{
    inspect_stored_transaction_identity,
    transaction_service_load_proposal_transactions_with_account_nonce_facts_from_storage,
    transaction_service_load_stored_transactions_from_storage,
    transaction_service_runtime_lookup_transaction_views_inner,
};
pub use views::*;

const TRANSACTION_QUEUE_DROP_WINDOW: Duration = Duration::from_secs(600);

const TRANSACTIONS_POS_IN_PERIOD_DATA: usize = 3;

/// Stable failure identifier returned when the native transaction lock is poisoned.
pub const DAG_TRANSACTION_SERVICE_TRANSACTION_LOCK_POISONED: &str =
    "DAG_TRANSACTION_SERVICE_TRANSACTION_LOCK_POISONED";

/// Transaction view source used by native verifier/lookup APIs.
pub const TM_TRANSACTION_VIEW_SOURCE_MISSING: u8 = 0;

/// Transaction view source for queue-backed transaction payloads.
pub const TM_TRANSACTION_VIEW_SOURCE_QUEUE: u8 = 1;

/// Transaction view source for non-finalized transaction sidecar payloads.
pub const TM_TRANSACTION_VIEW_SOURCE_NON_FINALIZED_SIDECAR: u8 = 2;

/// Transaction view source for recently-finalized transaction sidecar payloads.
pub const TM_TRANSACTION_VIEW_SOURCE_RECENTLY_FINALIZED_SIDECAR: u8 = 3;

/// Transaction view source for pending storage payloads.
pub const TM_TRANSACTION_VIEW_SOURCE_STORAGE_PENDING: u8 = 4;

/// Transaction view source for finalized regular storage payloads.
pub const TM_TRANSACTION_VIEW_SOURCE_STORAGE_FINALIZED_REGULAR: u8 = 5;

/// Transaction view source for finalized system storage payloads.
pub const TM_TRANSACTION_VIEW_SOURCE_STORAGE_FINALIZED_SYSTEM: u8 = 6;

/// No finalized transaction was found by native verification.
pub const TM_VERIFY_NOT_FINALIZED_SOURCE_NONE: u8 = 0;

/// Verification stopped on native recently-finalized sidecar state.
pub const TM_VERIFY_NOT_FINALIZED_SOURCE_RECENT_SIDECAR: u8 = 1;

/// Verification stopped on durable finalized transaction state.
pub const TM_VERIFY_NOT_FINALIZED_SOURCE_STORAGE: u8 = 2;

#[derive(Clone)]
struct TransactionServiceStoredTransactionRequest {
    input_index: u64,
    hash: [u8; 32],
}

#[derive(Debug, Clone, Eq, PartialEq)]
struct TransactionServiceStoredTransactionLookup {
    hash: [u8; 32],
    found: bool,
    source: u8,
    old_finalized: bool,
    tx_rlp: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct StoredTransactionIdentity {
    sender: [u8; 20],
    nonce: U256,
}

/// Immutable inputs for constructing and restoring the native transaction owner.
///
/// Queue and gas-cache capacities are derived from `queue_max_size`. The gas
/// oracle validates its own percentile configuration and restores finalized
/// history according to `gas_pricer_config`. `proposal_dag_gas_limit` is the
/// queue-weight limit used by pool-mode gas-price bids.
#[derive(Clone, Debug)]
pub struct TransactionServiceConfig {
    /// Maximum number of transactions retained by the native queue.
    pub queue_max_size: usize,
    /// Gas-oracle policy and restoration mode.
    pub gas_pricer_config: GasPricerConfig,
    /// Proposal weight used when deriving a pool gas-price bid.
    pub proposal_dag_gas_limit: u64,
}

/// Complete mutable transaction application state.
///
/// The state is published only inside [`TransactionService`] after transaction
/// count and gas-history restoration succeed. Its public fields are an internal
/// application-composition surface; callers must hold a [`TransactionServiceGuard`]
/// and must not retain references across external executor callbacks or expose
/// them through CXX.
pub struct TransactionServiceState {
    /// Live transaction count, payload sidecars, and gas-estimation cache.
    pub sidecar: TransactionManagerSidecar,
    /// Native pending-transaction queue.
    pub queue: TransactionQueue,
    /// Finalized-history gas oracle.
    pub gas_price_oracle: GasPriceOracle,
    /// Proposal weight used to derive the queue inclusion price.
    pub proposal_dag_gas_limit: u64,
    /// Shared durable storage used by migrated transaction routes.
    pub storage: Arc<Storage>,
    /// Last queue-drop observation used by compatibility telemetry.
    pub last_drop_observed: Option<Instant>,
    pub(crate) pool_evictions: PoolEvictionCounts,
    /// Native owner of the current proposal-packing session.
    pub transaction_packing: TransactionPackingService,
}

/// Process-lifetime removals from the pending transaction queue.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PoolEvictionCounts {
    pub overflow: u64,
    pub stale_nonce: u64,
}

/// Prepared persistence retained until a shared DAG/transaction batch commits.
pub(crate) struct PreparedDagTransactionSave {
    accepted: Vec<DagTransactionSaveAccepted>,
    accepted_payloads: Vec<NonFinalizedTransactionStoragePayload>,
    target_transaction_count: u64,
}

/// Fully prevalidated transaction live-state publication.
pub(crate) struct PreparedDagTransactionPublication {
    queue: TransactionQueue,
    sidecar: TransactionManagerSidecar,
    outcome: DagTransactionSaveOutcome,
}

pub(crate) struct PreparedFinalizedTransactionUpdate {
    queue: TransactionQueue,
    sidecar: TransactionManagerSidecar,
    pub(crate) count_write: Option<u64>,
    report: TransactionServiceFinalizedStatusReport,
}

impl PreparedFinalizedTransactionUpdate {
    pub(crate) fn install(
        self,
        state: &mut TransactionServiceState,
    ) -> TransactionServiceFinalizedStatusReport {
        state.queue = self.queue;
        state.sidecar = self.sidecar;
        state.pool_evictions.stale_nonce = state
            .pool_evictions
            .stale_nonce
            .saturating_add(self.report.finalized_account_purged.len() as u64);
        self.report
    }
}

/// Owned canonical payload used by transaction-sidecar mutation tasks.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransactionServicePayload {
    /// Canonical transaction identity.
    pub hash: H256,
    /// Canonical transaction RLP.
    pub transaction_rlp: Vec<u8>,
}

/// Native owner of transaction construction, restoration, and serialization.
///
/// One mutex protects queue, sidecar/cache/count, gas oracle, durable storage,
/// drop observation, and the packing subowner. Poisoning is mapped to the stable
/// [`DAG_TRANSACTION_SERVICE_TRANSACTION_LOCK_POISONED`] identifier.
pub struct TransactionService {
    state: Mutex<TransactionServiceState>,
}

/// Exclusive native transaction runtime guard.
///
/// The guard dereferences to the complete state and releases the transaction
/// lock on drop. It must never cross CXX or an EVM, FinalChain, network, event,
/// logging, thread-pool, or asynchronous executor boundary.
pub struct TransactionServiceGuard<'a>(MutexGuard<'a, TransactionServiceState>);

impl Deref for TransactionServiceGuard<'_> {
    type Target = TransactionServiceState;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for TransactionServiceGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

/// Removes live non-finalized sidecars after native DAG cleanup committed storage.
///
/// The operation is infallible and performs no storage writes. Hashes absent
/// from the sidecar are ignored so restart and duplicate cleanup remain safe.
pub(crate) fn remove_non_finalized_sidecars_after_dag_commit(
    runtime: &mut TransactionServiceState,
    hashes: &[H256],
) -> u64 {
    hashes.iter().fold(0, |removed, hash| {
        removed + u64::from(runtime.sidecar.remove_non_finalized(*hash))
    })
}

impl TransactionServiceState {
    /// Returns the transaction-pressure facts captured by a DAG proposer cursor.
    ///
    /// Both counts are observed under the transaction service lock. The snapshot
    /// contains no queue or sidecar references and may safely outlive the guard.
    pub(crate) fn dag_proposer_transaction_pressure(&self) -> (u64, u64) {
        (self.queue.size(), self.sidecar.non_finalized_size() as u64)
    }

    /// Restores the complete state used by [`TransactionService`].
    ///
    /// This constructor is exposed for focused native mechanics tests.
    /// Production publication must use
    /// [`TransactionService::restore`] so a partially restored state cannot
    /// escape without its native lock owner.
    pub fn restore(storage: Arc<Storage>, config: TransactionServiceConfig) -> Result<Self> {
        let initial_transaction_count = storage
            .metadata()
            .status_field(StatusField::TrxCount as u8)
            .context("TM_RUNTIME_TRANSACTION_COUNT_READ")?;
        let mut gas_price_oracle = GasPriceOracle::new(config.gas_pricer_config)?;
        gas_price_oracle
            .restore_from_storage(storage.as_ref())
            .context("TM_RUNTIME_GAS_PRICE_HISTORY_RESTORE")?;
        let gas_estimation_cache_size = config.queue_max_size / 10;
        let gas_estimation_cache_delete_step = config.queue_max_size / 100;
        Ok(Self {
            sidecar: TransactionManagerSidecar::new_with_gas_estimation_cache(
                initial_transaction_count,
                gas_estimation_cache_size,
                gas_estimation_cache_delete_step,
            ),
            queue: TransactionQueue::new(config.queue_max_size as u64),
            gas_price_oracle,
            proposal_dag_gas_limit: config.proposal_dag_gas_limit,
            storage,
            last_drop_observed: None,
            pool_evictions: PoolEvictionCounts::default(),
            transaction_packing: TransactionPackingService::new(),
        })
    }

    /// Returns the current transaction count.
    pub(crate) fn transaction_count(&self) -> u64 {
        self.sidecar.transaction_count()
    }

    /// Returns non-finalized sidecar size.
    pub(crate) fn non_finalized_size(&self) -> usize {
        self.sidecar.non_finalized_size()
    }

    /// Returns queue-only payload groups by sender/nonce.
    pub(crate) fn queue_transaction_groups(&self) -> Vec<Vec<TransactionQueueEntry>> {
        self.queue.all_transaction_groups()
    }

    /// Returns queue entry count currently available for proposer scans.
    pub(crate) fn transactions_are_proposable(&self, hashes: &[H256]) -> bool {
        hashes.iter().all(|&hash| self.queue.is_proposable(hash))
    }

    pub(crate) fn queue_size(&self) -> usize {
        self.queue.size() as usize
    }

    /// Returns proposable accounts currently tracked by Rust queue.
    pub(crate) fn queue_proposable_accounts(&self) -> Vec<H160> {
        self.queue.proposable_accounts()
    }

    /// Returns whether queue overflow/drop telemetry is currently warm.
    pub(crate) fn queue_transactions_dropped(&self) -> bool {
        self.last_drop_observed
            .is_some_and(|observed| observed.elapsed() < TRANSACTION_QUEUE_DROP_WINDOW)
    }

    /// Returns whether queue size by account exceeds the configured drop bound.
    pub(crate) fn queue_non_proposable_over_limit(&self) -> bool {
        self.queue.non_proposable_transactions_over_the_limit()
    }

    /// Returns the minimum inclusion gas price estimate for a weight limit.
    pub(crate) fn queue_min_gas_price_for_block_inclusion(&self, limit: u64) -> [u8; 32] {
        self.queue
            .min_gas_price_for_block_inclusion(limit)
            .to_big_endian()
    }
}
