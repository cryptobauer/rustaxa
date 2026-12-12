//! RocksDB repositories, concrete-state views and durable publication for Rustaxa.
//! Repository and transition APIs own key encoding, write batches and recovery
//! metadata. Their readers expose stored values at the requested scope or height.

pub mod application_control;
mod concrete_state;
mod config;
mod coordination;
mod dag;
mod db;
mod error;
mod final_chain;
mod metadata;
mod pbft;
mod period;
mod pillar;
mod rlp_size;
mod transaction;

pub(crate) const SINGLE_VALUE_KEY: [u8; 4] = 0i32.to_le_bytes();

pub use concrete_state::{
    BorrowedConcreteExecutionProbe, CertifiedConcreteCommit, ConcreteAccountMutation,
    ConcreteBlockOverlayDelta, ConcreteCheckpointReaders, ConcreteCodeInsertion,
    ConcreteCommitApproval, ConcreteExecutionProbe, ConcreteExecutionProbeView,
    ConcreteLifecycleObservation, ConcreteObserverAccountChange, ConcreteObserverPhaseDelta,
    ConcreteObserverPhaseOutput, ConcreteStateLifecycle, ConcreteStateMutationBatch,
    ConcreteStateReader, ConcreteStateReaderSource, ConcreteStateWriter, ConcreteStorageInventory,
    ConcreteStorageInventoryEntry, ConcreteStorageInventoryError, ConcreteStorageInventoryLimits,
    ConcreteStorageInventoryResource, ConcreteStorageMutation, ConcreteStoragePath,
    ConcreteStoreState, ConcreteTransitionBuilder, PreparedConcreteState,
    PreparedConcreteTransition, PreparedConcreteView, account_version_prefix,
    capture_concrete_failure, decode_physical_account, storage_version_prefix, versioned_key,
};
#[cfg(feature = "synthetic-fixtures")]
pub use concrete_state::{ConcreteCommittedPut, ConcreteCommittedReceipt};
pub use config::Column;
pub use config::Config;
pub use config::StatusField;
pub use dag::DagRepository;
pub use db::ExtraRewardVotesGuard;
pub use db::Storage;
pub use db::StorageReadSnapshot;
pub use db::StorageWriteBatch;
pub use db::{LightHistoryPruneReport, LightHistoryPruneRequest};
pub use error::{StorageError, storage_error_class};
pub use final_chain::FINAL_CHAIN_BLOOM_INDEX_LEVELS;
pub use final_chain::FINAL_CHAIN_BLOOM_INDEX_SIZE;
pub use final_chain::FinalChainBlockPublication;
pub use final_chain::FinalChainExecutionStatus;
pub use final_chain::FinalChainExternalEvmPendingPublication;
pub use final_chain::FinalChainLogBloomChunk;
pub use final_chain::FinalChainLogBloomIndexUpdate;
pub use final_chain::FinalChainPeriodSystemTransactionsUpdate;
pub use final_chain::FinalChainProposalPeriodDagLevelUpdate;
pub use final_chain::FinalChainRepository;
pub use final_chain::FinalChainRewardsStatsUpdate;
pub use final_chain::FinalChainTransactionIndexUpdate;
pub use final_chain::decode_final_chain_log_bloom_chunk;
pub use final_chain::encode_final_chain_log_bloom_chunk;
pub use final_chain::final_chain_log_bloom_chunk_id;
pub use final_chain::zero_final_chain_log_bloom_chunk;
pub use metadata::MetadataRepository;
pub use pbft::PbftRepository;
pub use pbft::{StoredFinalizedRewardVoteCursor, StoredTwoTPlusOneVotesBundle};
pub use period::PeriodRepository;
pub use pillar::PillarRepository;
pub use rustaxa_types::{FINAL_CHAIN_LOG_BLOOM_BYTES, FinalChainLogBloom};
pub use transaction::{StoredTransactionLocation, TransactionLocationError, TransactionRepository};
#[cfg(test)]
mod test_backend;
#[cfg(test)]
mod test_paths;

pub(crate) use coordination::OwnedEffectScope;
pub use coordination::{StorageCoordinationError, StorageCoordinator, StorageMutationGuard};
pub use db::{CoordinatedDatabase, OwnVerifiedVotesGuard};
#[cfg(feature = "production_integration_test")]
pub mod integration_inspection;
