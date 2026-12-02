/// Storage module for Rustaxa, using RocksDB as the underlying database.
///
/// TODO:
///   - Schema & data migrations (also consider stand alone tool for this)
///   - Rebuild (also consider stand alone tool for this)
///   - Revert to period (also consider stand alone tool for this)
///   - Remove temporary files
///   - Make configurable via toml
///
use anyhow::Result;
use rocksdb::{
    DBPinnableSlice, DBWithThreadMode, MultiThreaded, Options, SnapshotWithThreadMode, WriteBatch,
    WriteOptions,
};
use rustaxa_types::codec::rlp::dag::FinalizedDagBlockBundleRlp;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

use crate::Column;
use crate::Config;
use crate::DagRepository;
use crate::FinalChainRepository;
use crate::MetadataRepository;
use crate::PbftRepository;
use crate::PeriodRepository;
use crate::PillarRepository;
use crate::StorageError;
use crate::TransactionRepository;

mod prune;
mod rocks_backend;

pub use prune::{LightHistoryPruneReport, LightHistoryPruneRequest};

pub type IteratorItem = Result<(Box<[u8]>, Box<[u8]>)>;
/// Key/value tuple returned by seek-style helpers.
pub type KeyValueEntry = (Box<[u8]>, Box<[u8]>);
/// Iterator type for database queries.
pub type DbIterator<'a> = Box<dyn Iterator<Item = IteratorItem> + Send + Sync + 'a>;

/// Exclusive process-local capability for extra-reward-vote operations.
///
/// Holding this value serializes admission and reset storage operations. The
/// only public token-issuing operation commits the supplied reset batch before
/// advancing generation, so consumers cannot mint provenance independently of
/// a successful RocksDB commit.
pub struct ExtraRewardVotesGuard<'a> {
    _guard: MutexGuard<'a, ()>,
    _owner: crate::coordination::StorageObservationGuard<'a>,
    storage: &'a Storage,
    reset_generation: &'a AtomicU64,
}

impl ExtraRewardVotesGuard<'_> {
    pub(crate) fn record_committed_reset(&self) -> u64 {
        let previous = self
            .reset_generation
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |generation| {
                Some(generation.saturating_add(1))
            })
            .expect("extra-reward reset generation update cannot fail");
        previous.saturating_add(1)
    }

    fn commit_reset_batch_with(
        &self,
        batch: StorageWriteBatch,
        sync: bool,
        commit: impl FnOnce(StorageWriteBatch, bool) -> Result<()>,
    ) -> Result<u64> {
        commit(batch, sync)?;
        Ok(self.record_committed_reset())
    }

    /// Commits one locked reward-reset batch and returns its provenance token.
    ///
    /// RocksDB commit failure is returned without changing generation. After a
    /// successful commit the generation saturates at `u64::MAX`, preserving a
    /// non-zero valid token instead of wrapping into reserved generation zero.
    pub fn commit_reset_batch(&self, batch: StorageWriteBatch, sync: bool) -> Result<u64> {
        self.commit_reset_batch_with(batch, sync, |batch, sync| {
            self.storage.commit_write_batch_with_sync(batch, sync)
        })
    }
}

/// Trait abstracting database read operations.
pub trait DbReader: Send + Sync {
    /// The specific slice type returned by the backend.
    /// For RocksDB, this is `DBPinnableSlice` (zero-copy).
    /// For Mocks, this can be `Vec<u8>`.
    type Slice<'a>: AsRef<[u8]>
    where
        Self: 'a;

    fn get<'a>(&'a self, col: Column, key: &[u8]) -> Result<Option<Self::Slice<'a>>>;
    fn exist(&self, col: Column, key: &[u8]) -> Result<bool>;
    fn get_at_or_before(&self, col: Column, key: &[u8]) -> Result<Option<KeyValueEntry>>;
    fn get_at_or_after(&self, col: Column, key: &[u8]) -> Result<Option<KeyValueEntry>>;
    fn iter<'a>(&'a self, col: Column) -> DbIterator<'a>;
    fn iter_rev<'a>(&'a self, col: Column) -> DbIterator<'a>;
}

/// Trait abstracting database write operations.
pub trait DbWriter: Send + Sync {
    type Batch;

    fn create_batch(&self) -> Self::Batch;
    fn batch_put(
        &self,
        batch: &mut Self::Batch,
        col: Column,
        key: &[u8],
        value: &[u8],
    ) -> Result<()>;
    fn batch_delete(&self, batch: &mut Self::Batch, col: Column, key: &[u8]) -> Result<()>;
    fn commit_batch(&self, batch: Self::Batch) -> Result<()>;
    /// Commits a batch with an optional durability barrier.
    ///
    /// In-memory/test writers may use the default behavior; persistent RocksDB
    /// writers override this to honor `sync` through `WriteOptions`.
    fn commit_batch_with_sync(&self, batch: Self::Batch, _sync: bool) -> Result<()> {
        self.commit_batch(batch)
    }
    fn put(&self, col: Column, key: &[u8], value: &[u8]) -> Result<()>;
    fn delete(&self, col: Column, key: &[u8]) -> Result<()>;
}

/// Public batch type used by bridge-owned batch registries.
pub type StorageWriteBatch = WriteBatch;

/// Persistent backend shared by all repositories returned by `Storage`.
/// The raw writable handle cannot leave this module.
pub struct CoordinatedDatabase {
    raw: DBWithThreadMode<MultiThreaded>,
    coordinator: crate::StorageCoordinator,
}

impl CoordinatedDatabase {
    fn new(raw: DBWithThreadMode<MultiThreaded>) -> Self {
        Self {
            raw,
            coordinator: crate::StorageCoordinator::new(),
        }
    }
}

/// Retains the common owner before the own-vote serialization mutex.
pub struct OwnVerifiedVotesGuard<'a> {
    _guard: MutexGuard<'a, ()>,
    _owner: crate::coordination::StorageObservationGuard<'a>,
}

/// Read-only point reads from one database sequence.
///
/// All columns use the same RocksDB snapshot. Later writes through the same
/// storage handle do not change its values. Reads copy their result, preserve
/// missing and empty values, and return column or database errors.
///
/// The snapshot cannot outlive its storage owner.
///
/// ```compile_fail
/// use rustaxa_storage::{Storage, StorageReadSnapshot};
/// fn escape(storage: Storage) -> StorageReadSnapshot<'static> {
///     storage.read_snapshot()
/// }
/// ```
///
/// The snapshot does not expose write operations.
///
/// ```compile_fail
/// use rustaxa_storage::{Column, StorageReadSnapshot};
/// fn write(snapshot: &StorageReadSnapshot<'_>) {
///     snapshot.put(Column::Status, b"key", b"value");
/// }
/// ```
///
/// Its database handle is private.
///
/// ```compile_fail
/// use rustaxa_storage::StorageReadSnapshot;
/// fn database(snapshot: &StorageReadSnapshot<'_>) {
///     let _ = snapshot.db;
/// }
/// ```
pub struct StorageReadSnapshot<'a> {
    snapshot: SnapshotWithThreadMode<'a, DBWithThreadMode<MultiThreaded>>,
    db: &'a DBWithThreadMode<MultiThreaded>,
}

mod read_snapshot;

pub struct Storage {
    db: Arc<CoordinatedDatabase>,
    // Individual repositories splitting query/apply into domains.
    dag: DagRepository<CoordinatedDatabase>,
    pbft: PbftRepository<CoordinatedDatabase>,
    pillar: PillarRepository<CoordinatedDatabase>,
    period: PeriodRepository<CoordinatedDatabase>,
    transaction: TransactionRepository<CoordinatedDatabase>,
    metadata: MetadataRepository<CoordinatedDatabase>,
    final_chain: FinalChainRepository<CoordinatedDatabase>,
    own_verified_votes_lock: Mutex<()>,
    extra_reward_votes_lock: Mutex<()>,
    light_history_prune_lock: Mutex<()>,
    extra_reward_votes_reset_generation: AtomicU64,
}

impl Storage {
    #[cfg(feature = "production_integration_test")]
    pub fn integration_database_image(
        &self,
    ) -> Result<crate::integration_inspection::DatabaseImage> {
        let db = &self.db.raw;
        crate::integration_inspection::capture(db.path(), |name, remaining, maximum_rows| {
            let cf = db
                .cf_handle(name)
                .ok_or_else(|| anyhow::anyhow!("integration column missing"))?;
            crate::integration_inspection::collect_rows(
                db.iterator_cf(&cf, rocksdb::IteratorMode::Start),
                remaining,
                maximum_rows,
            )
        })
    }

    /// Shared mutation boundary for this storage owner. It grants no vote authority.
    pub fn mutation_coordinator(&self) -> &crate::StorageCoordinator {
        &self.db.coordinator
    }

    /// Captures one read sequence from this storage handle without blocking writes.
    /// The returned snapshot borrows this owner and exposes only point reads.
    pub fn read_snapshot(&self) -> StorageReadSnapshot<'_> {
        StorageReadSnapshot {
            snapshot: self.db.raw.snapshot(),
            db: &self.db.raw,
        }
    }

    pub fn new(config: Config) -> Result<Self> {
        std::fs::create_dir_all(&config.db_path).map_err(StorageError::Io)?;
        Self::open_database(config)
    }

    /// Opens an existing database with database and column creation disabled.
    pub fn open_existing(mut config: Config) -> Result<Self> {
        let metadata = std::fs::metadata(&config.db_path).map_err(StorageError::Io)?;
        if !metadata.is_dir() {
            return Err(StorageError::Io(std::io::Error::new(
                std::io::ErrorKind::NotADirectory,
                "existing database path is not a directory",
            ))
            .into());
        }
        config.create_if_missing = false;
        config.create_missing_column_families = false;
        Self::open_database(config)
    }

    fn open_database(config: Config) -> Result<Self> {
        let mut opts = Options::default();
        opts.create_if_missing(config.create_if_missing);
        opts.create_missing_column_families(config.create_missing_column_families);
        opts.set_compression_type(config.compression);
        opts.set_max_total_wal_size(config.max_total_wal_size);
        opts.set_db_write_buffer_size(config.db_write_buffer_size);
        opts.set_max_open_files(config.max_open_files);

        let descriptors = || {
            config
                .column_families
                .iter()
                .map(|col| col.descriptor(&opts))
                .collect::<Vec<_>>()
        };

        let db = DBWithThreadMode::<MultiThreaded>::open_cf_descriptors(
            &opts,
            &config.db_path,
            descriptors(),
        )
        .map_err(StorageError::Database)?;

        let db = Arc::new(CoordinatedDatabase::new(db));
        let dag = DagRepository::new(db.clone());
        let metadata = MetadataRepository::new(db.clone());
        let period = PeriodRepository::new(db.clone());
        let pillar = PillarRepository::new(db.clone());
        let pbft = PbftRepository::new(db.clone());
        let transaction = TransactionRepository::new(db.clone());
        let final_chain = FinalChainRepository::new(db.clone());

        Ok(Storage {
            db,
            dag,
            metadata,
            period,
            pillar,
            pbft,
            transaction,
            final_chain,
            own_verified_votes_lock: Mutex::new(()),
            extra_reward_votes_lock: Mutex::new(()),
            light_history_prune_lock: Mutex::new(()),
            extra_reward_votes_reset_generation: AtomicU64::new(0),
        })
    }

    /// Acquires the process-local serialization guard for own PBFT vote rows.
    ///
    /// Production queries, saves, and lifecycle/direct clears must hold this
    /// guard for their complete storage operation. Handles sharing an
    /// `Arc<Storage>` therefore cannot interleave enumeration with a save or
    /// clear commit. Poisoning is reported as a storage error instead of
    /// silently permitting an unserialized operation.
    pub fn lock_own_verified_votes(&self) -> Result<OwnVerifiedVotesGuard<'_>> {
        let owner = self.mutation_coordinator().observe();
        let guard = self.own_verified_votes_lock.lock().map_err(|_| {
            StorageError::Read("own verified votes serialization lock poisoned".into())
        })?;
        Ok(OwnVerifiedVotesGuard {
            _guard: guard,
            _owner: owner,
        })
    }

    /// Acquires the process-local serialization guard for extra reward votes.
    ///
    /// Production admission writes, queries, and finalization/reset executors
    /// hold this guard across their complete operation. Handles sharing an
    /// `Arc<Storage>` therefore cannot insert a stale reward vote between reset
    /// enumeration and commit. Lock poisoning is returned as a storage error.
    pub fn lock_extra_reward_votes(&self) -> Result<ExtraRewardVotesGuard<'_>> {
        let owner = self.mutation_coordinator().observe();
        let guard = self.extra_reward_votes_lock.lock().map_err(|_| {
            StorageError::Read("extra reward votes serialization lock poisoned".into())
        })?;
        Ok(ExtraRewardVotesGuard {
            _guard: guard,
            _owner: owner,
            storage: self,
            reset_generation: &self.extra_reward_votes_reset_generation,
        })
    }

    /// Returns the process-local provenance generation of the latest committed
    /// extra-reward-vote reset.
    ///
    /// Generation zero means this storage handle has not committed a reset.
    /// The counter is intentionally process-local and is not restored after a
    /// restart; restarted manager executors must obtain a new token from a new
    /// committed reset before reporting a reward-reset action.
    /// Admission writes deliberately do not change the generation, so a vote
    /// admitted for the next cycle cannot invalidate proof of the preceding
    /// reset. Callers use this only while validating a token returned by the
    /// Rust reset executor sharing this `Storage` instance.
    pub fn extra_reward_votes_reset_generation(&self) -> u64 {
        self.extra_reward_votes_reset_generation
            .load(Ordering::Acquire)
    }

    pub fn dag(&self) -> &DagRepository<CoordinatedDatabase> {
        &self.dag
    }

    pub fn period(&self) -> &PeriodRepository<CoordinatedDatabase> {
        &self.period
    }

    pub fn metadata(&self) -> &MetadataRepository<CoordinatedDatabase> {
        &self.metadata
    }

    pub fn pbft(&self) -> &PbftRepository<CoordinatedDatabase> {
        &self.pbft
    }

    pub fn pillar(&self) -> &PillarRepository<CoordinatedDatabase> {
        &self.pillar
    }

    pub fn transaction(&self) -> &TransactionRepository<CoordinatedDatabase> {
        &self.transaction
    }

    pub fn final_chain(&self) -> &FinalChainRepository<CoordinatedDatabase> {
        &self.final_chain
    }

    pub fn get_raw(&self, col: Column, key: &[u8]) -> Result<Option<Vec<u8>>> {
        Ok(DbReader::get(self, col, key)?.map(|v| v.as_ref().to_vec()))
    }

    pub fn seek_forward(&self, col: Column, key: &[u8]) -> Result<Option<KeyValueEntry>> {
        DbReader::get_at_or_after(self, col, key)
    }

    pub fn iter(&self, col: Column) -> DbIterator<'_> {
        DbReader::iter(self, col)
    }

    pub fn create_write_batch(&self) -> StorageWriteBatch {
        DbWriter::create_batch(self)
    }

    pub fn batch_put_raw(
        &self,
        batch: &mut StorageWriteBatch,
        col: Column,
        key: &[u8],
        value: &[u8],
    ) -> Result<()> {
        DbWriter::batch_put(self, batch, col, key, value)
    }

    pub fn batch_delete_raw(
        &self,
        batch: &mut StorageWriteBatch,
        col: Column,
        key: &[u8],
    ) -> Result<()> {
        DbWriter::batch_delete(self, batch, col, key)
    }

    /// Appends one RocksDB range tombstone to a caller-owned atomic batch.
    pub fn batch_delete_range_raw(
        &self,
        batch: &mut StorageWriteBatch,
        col: Column,
        from: &[u8],
        to: &[u8],
    ) -> Result<()> {
        let handle = self.db.raw.cf_handle(col.name()).ok_or_else(|| {
            StorageError::Config(format!("Missing column family: {}", col.name()))
        })?;
        col.validate_key(from)?;
        col.validate_key(to)?;
        batch.delete_range_cf(&handle, from, to);
        Ok(())
    }

    pub fn commit_write_batch_with_sync(&self, batch: StorageWriteBatch, sync: bool) -> Result<()> {
        DbWriter::commit_batch_with_sync(self.db.as_ref(), batch, sync)
    }

    pub(crate) fn commit_owned_effect_batch(
        &self,
        scope: &mut crate::OwnedEffectScope<'_>,
        batch: StorageWriteBatch,
        sync: bool,
    ) -> Result<()> {
        scope.validate_for(self.mutation_coordinator())?;
        scope.note_write_attempt();
        let result = DbWriter::commit_batch_with_sync(&self.db.raw, batch, sync);
        if result.is_err() {
            scope.poison();
        }
        result
    }

    #[cfg(test)]
    pub(crate) fn drop_column_for_application_scope_test(&self, column: Column) -> Result<()> {
        self.db
            .raw
            .drop_cf(column.name())
            .map_err(|error| anyhow::Error::from(error))
    }
}

#[cfg(test)]
mod native_predecessor_snapshot_tests;

impl DbReader for Storage {
    type Slice<'a> = DBPinnableSlice<'a>;

    fn exist(&self, col: Column, key: &[u8]) -> Result<bool> {
        DbReader::exist(&*self.db, col, key)
    }

    fn get<'a>(&'a self, col: Column, key: &[u8]) -> Result<Option<Self::Slice<'a>>> {
        DbReader::get(&*self.db, col, key)
    }

    fn get_at_or_before(&self, col: Column, key: &[u8]) -> Result<Option<KeyValueEntry>> {
        DbReader::get_at_or_before(&*self.db, col, key)
    }

    fn get_at_or_after(&self, col: Column, key: &[u8]) -> Result<Option<KeyValueEntry>> {
        DbReader::get_at_or_after(&*self.db, col, key)
    }

    fn iter<'a>(&'a self, col: Column) -> DbIterator<'a> {
        DbReader::iter(&*self.db, col)
    }

    fn iter_rev<'a>(&'a self, col: Column) -> DbIterator<'a> {
        DbReader::iter_rev(&*self.db, col)
    }
}

impl DbWriter for Storage {
    type Batch = WriteBatch;

    fn create_batch(&self) -> Self::Batch {
        DbWriter::create_batch(&*self.db)
    }

    fn batch_put(
        &self,
        batch: &mut Self::Batch,
        col: Column,
        key: &[u8],
        value: &[u8],
    ) -> Result<()> {
        DbWriter::batch_put(&*self.db, batch, col, key, value)
    }

    fn batch_delete(&self, batch: &mut Self::Batch, col: Column, key: &[u8]) -> Result<()> {
        DbWriter::batch_delete(&*self.db, batch, col, key)
    }

    fn commit_batch(&self, batch: Self::Batch) -> Result<()> {
        DbWriter::commit_batch(&*self.db, batch)
    }

    fn commit_batch_with_sync(&self, batch: Self::Batch, sync: bool) -> Result<()> {
        DbWriter::commit_batch_with_sync(&*self.db, batch, sync)
    }

    fn put(&self, col: Column, key: &[u8], value: &[u8]) -> Result<()> {
        DbWriter::put(&*self.db, col, key, value)
    }

    fn delete(&self, col: Column, key: &[u8]) -> Result<()> {
        DbWriter::delete(&*self.db, col, key)
    }
}

#[cfg(test)]
mod tests;
