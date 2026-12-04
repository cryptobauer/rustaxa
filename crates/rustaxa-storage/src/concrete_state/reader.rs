//! Descriptor-pinned RocksDB implementation of the concrete-state read port.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use rocksdb::{
    ColumnFamilyDescriptor, DB, DBIteratorWithThreadMode, Direction, IteratorMode, Options,
};
use rustaxa_types::FinalChainBlockNumber;
use rustaxa_types::concrete_state::{
    ConcreteAccountRecord, ConcreteRead, ConcreteReadError, ConcreteStateIdentity,
    ConcreteStateRead, ConcreteStorageKey,
};

use super::codec::{
    account_version_prefix, decode_descriptor, decode_physical_account, keccak256,
    storage_prefix_for_path, storage_trie_path, storage_version_prefix, versioned_key,
};
use super::diagnostics::{diagnostic_error, diagnostic_io};
use super::physical_node::{
    InventoryError, InventoryLimits, InventoryResource, PathProof, PhysicalTrieStore,
    SelectedVersion, TrieSchema, inventory_storage_trie, verify_path,
};
use super::snapshot::OwnedSnapshot;

const DESCRIPTOR_KEY: &[u8] = b"last_committed_descriptor";
const REQUIRED_COLUMNS: &[&str] = &["default", "1", "2", "3", "4", "5", "6", "7", "8"];

/// Immutable reader for one verified concrete-state database generation.
///
/// Construction opens an existing database with RocksDB's read-only API and
/// requires its descriptor to equal the committed identity supplied by
/// FinalChain. An older requested identity is accepted only alongside that
/// verified descriptor and remains subject to per-read proofs. The handle never
/// creates a database or column family. Account reads authenticate
/// one trie path against the pinned root. Storage reads expose the selected
/// physical history row, including orphan rows retained outside a current
/// account storage root. Callers may separately authenticate logical slot
/// membership with [`Self::verify_storage_path`]. A missing row or proof
/// dependency is `HistoryUnavailable`; without explicit pruning evidence this
/// reader never reports `Pruned`.
pub struct ConcreteStateReader {
    db: ReadOwner,
    identity: ConcreteStateIdentity,
}

/// Creates a read snapshot of the concrete database held by the application.
pub struct ConcreteStateReaderSource {
    db: Arc<DB>,
    recovery: Option<RecoveryRead>,
}

struct RecoveryRead {
    prior: ConcreteStateIdentity,
    durable: ConcreteStateIdentity,
    pending: Option<Vec<u8>>,
}

impl ConcreteStateReaderSource {
    pub(super) fn new(db: Arc<DB>) -> Self {
        Self { db, recovery: None }
    }

    pub(crate) fn for_recovery(
        mut self,
        prior: ConcreteStateIdentity,
        durable: ConcreteStateIdentity,
        pending: Option<Vec<u8>>,
    ) -> Self {
        self.recovery = Some(RecoveryRead {
            prior,
            durable,
            pending,
        });
        self
    }

    /// Pins the current database sequence and compares its descriptor to the FinalChain head.
    pub fn at_committed(
        &self,
        expected: ConcreteStateIdentity,
    ) -> Result<ConcreteStateReader, ConcreteReadError> {
        let db = ReadOwner::snapshot(Arc::clone(&self.db))?;
        let observed = current_identity(&db)?;
        let (durable, pending) = match &self.recovery {
            Some(recovery) if recovery.prior == expected => {
                (recovery.durable, recovery.pending.as_deref())
            }
            Some(recovery) => {
                return Err(ConcreteReadError::IdentityMismatch {
                    expected,
                    observed: recovery.prior,
                });
            }
            None => (expected, None),
        };
        if observed != durable {
            return Err(ConcreteReadError::IdentityMismatch {
                expected: durable,
                observed,
            });
        }
        if db
            .get(super::lifecycle::PENDING_KEY)
            .map_err(|e| diagnostic_io(e, "snapshot_read", "default", "pending"))?
            .as_deref()
            != pending
        {
            return Err(ConcreteReadError::Corrupt(
                "Concrete publication marker mismatch".into(),
            ));
        }
        Ok(ConcreteStateReader {
            db,
            identity: expected,
        })
    }
}

pub use checkpoints::ConcreteCheckpointReaders;

pub(super) enum ReadOwner {
    Offline(DB),
    Snapshot(OwnedSnapshot),
}

impl ReadOwner {
    pub(super) fn snapshot(db: Arc<DB>) -> Result<Self, ConcreteReadError> {
        OwnedSnapshot::new(db).map(Self::Snapshot)
    }

    fn db(&self) -> &DB {
        match self {
            Self::Offline(db) => db,
            Self::Snapshot(snapshot) => snapshot.db(),
        }
    }

    pub(super) fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, rocksdb::Error> {
        match self {
            Self::Offline(db) => db.get(key),
            Self::Snapshot(snapshot) => snapshot.get(key),
        }
    }

    fn get_cf(
        &self,
        column: &str,
        key: impl AsRef<[u8]>,
        operation: &'static str,
        key_label: &str,
    ) -> Result<Option<Vec<u8>>, ConcreteReadError> {
        let handle = self.db().cf_handle(column).ok_or_else(|| {
            ConcreteReadError::Corrupt(format!("column family {column:?} is missing"))
        })?;
        match self {
            Self::Offline(db) => db.get_cf(&handle, key),
            Self::Snapshot(snapshot) => snapshot.get_cf(&handle, key),
        }
        .map_err(|error| diagnostic_io(error, operation, column, key_label))
    }

    fn iterator_cf<'a>(
        &'a self,
        column: &str,
        mode: IteratorMode<'_>,
    ) -> Result<DBIteratorWithThreadMode<'a, DB>, ConcreteReadError> {
        let handle = self.db().cf_handle(column).ok_or_else(|| {
            ConcreteReadError::Corrupt(format!("column family {column:?} is missing"))
        })?;
        Ok(match self {
            Self::Offline(db) => db.iterator_cf(&handle, mode),
            Self::Snapshot(snapshot) => snapshot.iterator_cf(&handle, mode),
        })
    }
}

/// Authenticated logical result for one storage path. This diagnostic is
/// separate from [`ConcreteStateRead::storage`], which exposes retained physical
/// history even when a row is orphaned from the current account trie.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ConcreteStoragePath {
    Member(Vec<u8>),
    NonMember,
}

mod native_value;

/// Explicit ceilings for one authenticated storage-trie inventory.
///
/// Nodes include hashed and embedded decoded trie nodes. Leaves count live storage paths,
/// and value bytes count the exact selected physical values retained in the result. Zero is
/// a valid limit. Exceeding any limit fails without returning a partial inventory.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ConcreteStorageInventoryLimits {
    pub max_nodes: u64,
    pub max_leaves: u64,
    pub max_value_bytes: u64,
}

/// One authenticated live storage leaf keyed by its irreversible trie path hash.
///
/// `hashed_path` is `keccak256(logical_key)`. The inventory cannot invert it or infer the
/// native/EVM meaning of an unknown key. `value` preserves the exact selected physical bytes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConcreteStorageInventoryEntry {
    pub hashed_path: [u8; 32],
    pub value: Vec<u8>,
}

/// Complete authenticated live storage leaves for one account at one exact identity.
///
/// Success proves coverage of the live trie rooted at `storage_root`. It does not prove
/// all-ever historical keys, deleted slots, semantic catalog completeness, or linkage of a
/// caller-supplied historical identity to a finalized header. Entries are sorted by hashed
/// path. A present account without a storage root has a complete empty inventory.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConcreteStorageInventory {
    pub identity: ConcreteStateIdentity,
    pub address: [u8; 20],
    pub storage_root: Option<[u8; 32]>,
    pub nodes_visited: u64,
    pub value_bytes: u64,
    pub entries: Vec<ConcreteStorageInventoryEntry>,
}

/// Resource whose caller-supplied inventory ceiling was exceeded.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConcreteStorageInventoryResource {
    Nodes,
    Leaves,
    ValueBytes,
}

/// Fail-closed outcome for an authenticated storage inventory.
///
/// Read errors preserve identity and integrity diagnostics. Limit errors report the first
/// required count that exceeded its ceiling; neither error exposes partial entries.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ConcreteStorageInventoryError {
    Read(ConcreteReadError),
    LimitExceeded {
        resource: ConcreteStorageInventoryResource,
        limit: u64,
        required: u64,
    },
}

impl std::fmt::Display for ConcreteStorageInventoryError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "concrete storage inventory: {self:?}")
    }
}

impl std::error::Error for ConcreteStorageInventoryError {}

impl ConcreteStateReader {
    /// Opens `state_db` read-only and pins `expected`.
    /// No writable owner may be open for this path while this reader exists.
    /// Every reference concrete-state column must exist.
    pub fn open_read_only(
        path: impl AsRef<Path>,
        expected: ConcreteStateIdentity,
    ) -> Result<Self, ConcreteReadError> {
        Self::open_historical_read_only(path, expected, expected)
    }

    /// No writable owner may be open for this path while this reader exists.
    /// Opens a reader pinned to an older FinalChain-supplied identity while
    /// independently requiring the database's current descriptor to equal
    /// `committed`. This does not attest the caller-supplied historical identity
    /// or assert broad retention. Account and explicit logical-path reads still
    /// authenticate the requested root; raw slot selection remains independent,
    /// and missing physical storage history remains unavailable.
    pub fn open_historical_read_only(
        path: impl AsRef<Path>,
        committed: ConcreteStateIdentity,
        requested: ConcreteStateIdentity,
    ) -> Result<Self, ConcreteReadError> {
        let db = ReadOwner::Offline(open_database_read_only(path.as_ref())?);
        let observed = current_identity(&db)?;
        if committed.period.as_u64() > observed.period.as_u64() {
            return Err(ConcreteReadError::FuturePeriod {
                requested: committed.period,
                committed: observed.period,
            });
        }
        if committed != observed {
            return Err(ConcreteReadError::IdentityMismatch {
                expected: committed,
                observed,
            });
        }
        if requested.period.as_u64() > committed.period.as_u64() {
            return Err(ConcreteReadError::FuturePeriod {
                requested: requested.period,
                committed: committed.period,
            });
        }
        if requested.period == committed.period && requested.state_root != committed.state_root {
            return Err(ConcreteReadError::IdentityMismatch {
                expected: requested,
                observed: committed,
            });
        }
        Ok(Self {
            db,
            identity: requested,
        })
    }

    /// Verifies the logical slot path under the pinned account storage root.
    /// Account or slot non-membership is returned independently of any retained
    /// orphan physical row. Missing nodes or referenced values fail closed.
    pub fn verify_storage_path(
        &self,
        address: [u8; 20],
        key: ConcreteStorageKey,
    ) -> Result<ConcreteStoragePath, ConcreteReadError> {
        verify_storage_path(self, address, key)
    }
}

mod checkpoints;
mod dpos_config;

pub(super) fn map_inventory_error(error: InventoryError) -> ConcreteStorageInventoryError {
    match error {
        InventoryError::Read(error) => ConcreteStorageInventoryError::Read(error),
        InventoryError::LimitExceeded {
            resource,
            limit,
            required,
        } => ConcreteStorageInventoryError::LimitExceeded {
            resource: match resource {
                InventoryResource::Nodes => ConcreteStorageInventoryResource::Nodes,
                InventoryResource::Leaves => ConcreteStorageInventoryResource::Leaves,
                InventoryResource::ValueBytes => ConcreteStorageInventoryResource::ValueBytes,
            },
            limit,
            required,
        },
    }
}

fn read_account<S: PhysicalTrieStore>(
    store: &S,
    address: [u8; 20],
) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError> {
    let prefix = account_version_prefix(address);
    let selected = store.value("3", prefix, store.identity().period)?;
    let proof = verify_path(
        store,
        store.identity().state_root,
        prefix,
        "2",
        "3",
        |path| path,
        TrieSchema::Account,
    )?;
    reconcile(proof, selected, |bytes| decode_physical_account(&bytes))
}

fn read_storage<S: PhysicalTrieStore>(
    store: &S,
    address: [u8; 20],
    key: ConcreteStorageKey,
) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
    let selected = store.value(
        "5",
        storage_version_prefix(address, key),
        store.identity().period,
    )?;
    let Some(selected) = selected else {
        return Err(ConcreteReadError::HistoryUnavailable(store.identity()));
    };
    if selected.value.is_empty() {
        Ok(ConcreteRead::Tombstone)
    } else {
        Ok(ConcreteRead::Present(selected.value))
    }
}

fn verify_storage_path<S: PhysicalTrieStore>(
    store: &S,
    address: [u8; 20],
    key: ConcreteStorageKey,
) -> Result<ConcreteStoragePath, ConcreteReadError> {
    let root = match read_account(store, address)? {
        ConcreteRead::Present(record) => record.account.storage_root,
        ConcreteRead::Absent | ConcreteRead::Tombstone => {
            return Ok(ConcreteStoragePath::NonMember);
        }
    };
    let Some(root) = root else {
        return Ok(ConcreteStoragePath::NonMember);
    };
    let path = storage_trie_path(key);
    verify_path(
        store,
        root,
        path,
        "4",
        "5",
        |leaf_path| storage_prefix_for_path(address, leaf_path),
        TrieSchema::Storage,
    )
    .map(|proof| match proof {
        PathProof::Member(value) => ConcreteStoragePath::Member(value),
        PathProof::NonMember => ConcreteStoragePath::NonMember,
    })
}

fn reconcile<T>(
    proof: PathProof,
    selected: Option<SelectedVersion>,
    decode: impl FnOnce(Vec<u8>) -> Result<T, ConcreteReadError>,
) -> Result<ConcreteRead<T>, ConcreteReadError> {
    match (proof, selected) {
        (PathProof::Member(proved), Some(selected)) if selected.value == proved => {
            if proved.is_empty() {
                Err(ConcreteReadError::Corrupt(
                    "trie membership selected an empty version".into(),
                ))
            } else {
                decode(proved).map(ConcreteRead::Present)
            }
        }
        (PathProof::Member(_), _) => Err(ConcreteReadError::Corrupt(
            "trie member and selected physical version differ".into(),
        )),
        (PathProof::NonMember, Some(selected)) if selected.value.is_empty() => {
            Ok(ConcreteRead::Tombstone)
        }
        (PathProof::NonMember, Some(_)) => Err(ConcreteReadError::Corrupt(
            "trie non-membership conflicts with a live physical version".into(),
        )),
        (PathProof::NonMember, None) => Ok(ConcreteRead::Absent),
    }
}

fn read_code(
    db: &ReadOwner,
    identity: ConcreteStateIdentity,
    code_hash: [u8; 32],
) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
    let Some(code) = db.get_cf("1", code_hash, "code_get", "code_hash")? else {
        return Err(ConcreteReadError::HistoryUnavailable(identity));
    };
    if keccak256(&code) != code_hash {
        return Err(ConcreteReadError::Corrupt(
            "code bytes do not match their Keccak-256 key".into(),
        ));
    }
    Ok(ConcreteRead::Present(code))
}

fn open_database_read_only(path: &Path) -> Result<DB, ConcreteReadError> {
    let mut options = Options::default();
    options.create_if_missing(false);
    options.create_missing_column_families(false);
    let columns = DB::list_cf(&options, path)
        .map_err(|e| diagnostic_io(e, "list_cf", "unavailable", "column_names"))?;
    let present = columns.iter().map(String::as_str).collect::<BTreeSet<_>>();
    for required in REQUIRED_COLUMNS {
        if !present.contains(required) {
            return Err(ConcreteReadError::Corrupt(format!(
                "concrete state column family {required:?} is missing"
            )));
        }
    }
    let descriptors = columns
        .iter()
        .map(|name| ColumnFamilyDescriptor::new(name, Options::default()));
    DB::open_cf_descriptors_read_only(&options, path, descriptors, false)
        .map_err(|e| diagnostic_io(e, "read_only_open", "unavailable", "database"))
}

fn current_identity(db: &ReadOwner) -> Result<ConcreteStateIdentity, ConcreteReadError> {
    let descriptor = db
        .get(DESCRIPTOR_KEY)
        .map_err(|e| diagnostic_io(e, "descriptor_get", "default", "descriptor"))?
        .ok_or_else(|| ConcreteReadError::Corrupt("concrete descriptor is missing".into()))?;
    decode_descriptor(&descriptor)
}

impl ConcreteStateRead for ConcreteStateReader {
    fn identity(&self) -> ConcreteStateIdentity {
        self.identity
    }

    fn account(
        &self,
        address: [u8; 20],
    ) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError> {
        read_account(self, address)
    }

    fn storage(
        &self,
        address: [u8; 20],
        key: ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        read_storage(self, address, key)
    }

    fn code(&self, code_hash: [u8; 32]) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        read_code(&self.db, self.identity, code_hash)
    }
}

impl PhysicalTrieStore for ConcreteStateReader {
    fn identity(&self) -> ConcreteStateIdentity {
        self.identity
    }

    fn node(&self, column: &str, hash: [u8; 32]) -> Result<Option<Vec<u8>>, ConcreteReadError> {
        self.db.get_cf(column, hash, "node_get", "trie_node")
    }

    fn value(
        &self,
        column: &str,
        prefix: [u8; 32],
        period: FinalChainBlockNumber,
    ) -> Result<Option<SelectedVersion>, ConcreteReadError> {
        selected_version(&self.db, column, prefix, period)
    }
}

fn selected_version(
    db: &ReadOwner,
    column: &str,
    prefix: [u8; 32],
    period: FinalChainBlockNumber,
) -> Result<Option<SelectedVersion>, ConcreteReadError> {
    let target = versioned_key(prefix, period);
    let mut iterator = db.iterator_cf(column, IteratorMode::From(&target, Direction::Reverse))?;
    let Some(entry) = iterator.next() else {
        return Ok(None);
    };
    let (key, value) =
        entry.map_err(|e| diagnostic_io(e, "history_seek_next", column, "versioned_value"))?;
    if key.len() != 40 {
        if key.starts_with(&prefix) {
            return Err(ConcreteReadError::Corrupt(format!(
                "versioned value key in column {column:?} is not 40 bytes"
            )));
        }
        return Ok(None);
    }
    if key[..32] != prefix {
        return Ok(None);
    }
    Ok(Some(SelectedVersion {
        value: value.to_vec(),
    }))
}

#[cfg(test)]
mod tests;
