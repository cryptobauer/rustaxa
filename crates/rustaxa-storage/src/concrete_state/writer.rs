//! Preparation and unpublished persistence of incremental concrete-state rows.
//!
//! This module deliberately stops before durable head publication. It validates
//! the current descriptor, derives trie roots, and can stage compatible rows in
//! the existing columns. FinalChain lifecycle code must later atomically bind
//! those rows to descriptor, provenance, and publication state.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use rlp::{Rlp, RlpStream};
#[cfg(test)]
use rocksdb::IteratorMode;
use rocksdb::{ColumnFamilyDescriptor, DB, Options, WriteBatch};
use rustaxa_types::FinalChainBlockNumber;
use rustaxa_types::concrete_state::{
    ConcreteAccountRecord, ConcreteRead, ConcreteReadError, ConcreteStateIdentity,
    ConcreteStateRead, ConcreteStorageKey,
};

use super::codec::{
    account_version_prefix, corrupt, decode_descriptor, decode_physical_account, empty_trie_root,
    keccak256, storage_prefix_for_path, storage_trie_path, storage_version_prefix, versioned_key,
};
use super::diagnostics::{diagnostic_io, io_error};
use super::physical_node::{
    AccountProofCache, InventoryLimits, PathProof, PhysicalTrieStore, ProjectionBranches,
    SelectedVersion, TrieSchema, inventory_account_trie, inventory_touched_storage_trie,
    verify_account_path, verify_path,
};
use super::reader::ConcreteStoragePath;
use super::trie_writer::{IncrementalTrie, TrieWriteStore};

const DESCRIPTOR_KEY: &[u8] = b"last_committed_descriptor";
pub(super) const REQUIRED_COLUMNS: &[&str] = &["default", "1", "2", "3", "4", "5", "6", "7", "8"];
static NEXT_WRITER_ID: AtomicU64 = AtomicU64::new(1);
type OrderedStorageChanges = BTreeMap<[u8; 20], Vec<(ConcreteStorageKey, Option<Vec<u8>>)>>;

/// One account-row change. Storage roots in upsert records are never trusted:
/// the writer preserves the authenticated prior root or replaces it with the
/// incrementally derived root when this batch changes slots.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ConcreteAccountMutation {
    Upsert {
        address: [u8; 20],
        record: ConcreteAccountRecord,
    },
    Delete {
        address: [u8; 20],
    },
}

impl ConcreteStateRead for ConcreteStateWriter {
    fn identity(&self) -> ConcreteStateIdentity {
        self.prior
    }

    fn account(
        &self,
        address: [u8; 20],
    ) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError> {
        self.verified_account(None, address)
    }

    fn storage(
        &self,
        address: [u8; 20],
        key: ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        match select_version(
            &self.db,
            "5",
            storage_version_prefix(address, key),
            self.prior.period,
        )? {
            Some(value) if value.is_empty() => Ok(ConcreteRead::Tombstone),
            Some(value) => Ok(ConcreteRead::Present(value)),
            None => Err(ConcreteReadError::HistoryUnavailable(self.prior)),
        }
    }

    fn code(&self, code_hash: [u8; 32]) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        let Some(code) = self.get("1", &code_hash)? else {
            return Err(ConcreteReadError::HistoryUnavailable(self.prior));
        };
        if keccak256(&code) != code_hash {
            return Err(corrupt("code bytes do not match their Keccak-256 key"));
        }
        Ok(ConcreteRead::Present(code))
    }
}

impl ConcreteAccountMutation {
    fn address(&self) -> [u8; 20] {
        match self {
            Self::Upsert { address, .. } | Self::Delete { address } => *address,
        }
    }
}

/// One physical slot-history change at a logical pre-hash key. `None` writes
/// the reference empty version-row tombstone and removes trie membership.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConcreteStorageMutation {
    pub address: [u8; 20],
    pub key: ConcreteStorageKey,
    pub value: Option<Vec<u8>>,
}

/// Immutable code installation. The key must be Keccak-256 of `code` and an
/// existing row may only be restaged with identical bytes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConcreteCodeInsertion {
    pub code_hash: [u8; 32],
    pub code: Vec<u8>,
}

/// Storage-owned mutation input for exactly one consecutive state period.
/// Ordinary EVM slots and native raw slots use the same logical-key boundary;
/// the caller must not pass an already hashed physical key.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ConcreteStateMutationBatch {
    pub accounts: Vec<ConcreteAccountMutation>,
    pub storage: Vec<ConcreteStorageMutation>,
    pub code: Vec<ConcreteCodeInsertion>,
}

/// One settled observer phase applied in the exact supplied slot order.
///
/// Account and code keys must be unique. Storage operations may repeat a
/// logical key because ordinary writes precede raw writes and both operations
/// can affect the compatible trie and physical tombstone outcome. Empty live
/// bytes are invalid; use `value: None` for deletion. The caller supplies
/// logical keys, never pre-hashed trie or database keys.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ConcreteObserverPhaseDelta {
    pub accounts: Vec<ConcreteAccountMutation>,
    pub storage: Vec<ConcreteStorageMutation>,
    pub code: Vec<ConcreteCodeInsertion>,
}

/// Stages the final live trie and retained rows from accounts deleted in the block.
#[derive(Default)]
pub struct ConcreteBlockOverlayDelta {
    pub phase: ConcreteObserverPhaseDelta,
    pub reset_storage: BTreeSet<[u8; 20]>,
    pub retired_storage: Vec<ConcreteStorageMutation>,
}

/// Validated, deterministic compatible rows for one unpublished generation.
/// Fields and construction stay private so callers cannot forge a root/write
/// pairing or retarget rows to another writer/database generation.
#[derive(Debug)]
pub struct PreparedConcreteState {
    prior: ConcreteStateIdentity,
    next: ConcreteStateIdentity,
    writer_id: u64,
    sequence: u64,
    changed_accounts: Vec<([u8; 20], ConcreteRead<ConcreteAccountRecord>)>,
    storage_owners: BTreeSet<[u8; 20]>,
    accounts: Option<transition::AccountRows>,
    pub(super) rows: BTreeMap<RowKey, Vec<u8>>,
}

/// Immutable borrowed execution view of one unpublished prepared phase.
///
/// Construction and lifetime remain lifecycle-controlled. Reads use the exact
/// prepared root and in-memory physical rows before the pinned durable prior.
/// Missing durable physical history remains unavailable. This view cannot be
/// used as a committed-state reader and exposes no mutation or publication API.
pub struct PreparedConcreteView<'a> {
    writer: &'a ConcreteStateWriter,
    prepared: &'a PreparedConcreteState,
}

mod content;
pub(crate) use content::PriorAccountProofs;
mod historical;
mod preparation;
mod probe;
mod retention;
mod transition;

pub use probe::{
    BorrowedConcreteExecutionProbe, ConcreteExecutionProbe, ConcreteExecutionProbeView,
};
pub(super) use transition::{ConcreteTransitionWriter, SealedConcreteTransition};

impl PreparedConcreteView<'_> {
    /// Proves one logical storage path in this exact unpublished preparation.
    /// Missing or invalid proof dependencies fail; raw history stays separate.
    /// This proof does not publish state or provide committed-reader authority.
    pub fn verify_storage_path(
        &self,
        address: [u8; 20],
        key: ConcreteStorageKey,
    ) -> Result<ConcreteStoragePath, ConcreteReadError> {
        self.writer
            .verify_prepared_storage_path(self.prepared, address, key)
    }
}

impl rustaxa_types::concrete_state::execution::ConcreteExecutionRead for PreparedConcreteView<'_> {
    fn identity(&self) -> ConcreteStateIdentity {
        self.prepared.next
    }

    fn account(
        &self,
        address: [u8; 20],
    ) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError> {
        self.writer.prepared_account(self.prepared, address)
    }

    fn storage(
        &self,
        address: [u8; 20],
        key: ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        self.writer.prepared_storage(self.prepared, address, key)
    }

    fn code(&self, code_hash: [u8; 32]) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        self.writer.prepared_code(self.prepared, code_hash)
    }
}

impl PreparedConcreteState {
    /// Identity derived from the prepared account trie. This is not a published
    /// descriptor and does not attest durable lifecycle completion.
    pub fn next_identity(&self) -> ConcreteStateIdentity {
        self.next
    }

    /// Number of compatible column-family rows staged by this preparation.
    pub fn row_count(&self) -> usize {
        self.rows.len()
            + self
                .accounts
                .as_ref()
                .map_or(0, |a| a.nodes.len() + a.versions.len())
    }

    pub(super) fn changed_accounts(&self) -> &[([u8; 20], ConcreteRead<ConcreteAccountRecord>)] {
        &self.changed_accounts
    }

    pub(super) fn token(&self) -> (u64, u64) {
        (self.writer_id, self.sequence)
    }
}

mod order;

pub(super) type RowKey = LookupKey<'static>;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct LookupKey<'a> {
    pub(super) column: &'static str,
    pub(super) key: std::borrow::Cow<'a, [u8]>,
}

/// Mutable handle for compatible concrete-state preparation. Opening requires
/// an exact descriptor match. The handle neither creates a database nor
/// publishes descriptors, provenance, catalogs, or application markers.
pub struct ConcreteStateWriter {
    pub(super) db: Arc<DB>,
    path: PathBuf,
    prior: ConcreteStateIdentity,
    durable_prior: ConcreteStateIdentity,
    writer_id: u64,
    sequence: Cell<u64>,
    persisted_sequence: Cell<Option<u64>>,
    phase_branches: Option<ProjectionBranches>,
    transition_versions: Option<Box<version_probe::TransitionVersions>>,
}

impl ConcreteStateWriter {
    /// Opens all existing reference columns read-write and verifies `prior`
    /// against the persisted descriptor. No missing file or column is created.
    pub fn open(
        path: impl AsRef<Path>,
        prior: ConcreteStateIdentity,
    ) -> Result<Self, ConcreteReadError> {
        let path = path.as_ref();
        let db = open_existing_database(path, false)?;
        let observed = current_identity(&db)?;
        if observed != prior {
            return Err(ConcreteReadError::IdentityMismatch {
                expected: prior,
                observed,
            });
        }
        Ok(Self {
            db: Arc::new(db),
            path: path.to_path_buf(),
            prior,
            durable_prior: prior,
            writer_id: NEXT_WRITER_ID.fetch_add(1, Ordering::Relaxed),
            sequence: Cell::new(0),
            persisted_sequence: Cell::new(None),
            phase_branches: None,
            transition_versions: None,
        })
    }
}

mod version_probe;
use version_probe::VersionProbe;

struct PreparedTrieStore<'a> {
    durable_accounts: Option<&'a VersionProbe>,
    writer: &'a ConcreteStateWriter,
    prepared: Option<&'a PreparedConcreteState>,
    phase_rows: Option<&'a BTreeMap<RowKey, Vec<u8>>>,
    identity: ConcreteStateIdentity,
    node_column: &'static str,
    value_column: &'static str,
    address: Option<[u8; 20]>,
}

impl PreparedTrieStore<'_> {
    fn prepared_row<'a>(&'a self, column: &'static str, bytes: &'a [u8]) -> Option<&'a [u8]> {
        let key = LookupKey {
            column,
            key: bytes.into(),
        };
        self.phase_rows
            .and_then(|rows| rows.get(&key))
            .or_else(|| self.prepared.and_then(|state| state.lookup(&key)))
            .map(Vec::as_slice)
    }

    fn value_for_prefix(&self, prefix: [u8; 32]) -> Result<Option<Vec<u8>>, ConcreteReadError> {
        self.version_bytes(&versioned_key(prefix, self.identity.period))
            .map(|row| row.map(std::borrow::Cow::into_owned))
    }
}

impl TrieWriteStore for PreparedTrieStore<'_> {
    fn projection(&self) -> Option<&ProjectionBranches> {
        self.writer.phase_branches.as_ref()
    }

    fn node<'a>(
        &'a self,
        column: &str,
        hash: &'a [u8; 32],
    ) -> Result<Option<std::borrow::Cow<'a, [u8]>>, ConcreteReadError> {
        if column != self.node_column {
            return Err(corrupt("trie requested an unexpected node column"));
        }
        if (self.phase_rows.is_some() || self.prepared.is_some())
            && let Some(node) = self.prepared_row(self.node_column, hash)
        {
            return Ok(Some(std::borrow::Cow::Borrowed(node)));
        }
        let handle = self
            .writer
            .db
            .cf_handle(column)
            .ok_or_else(|| corrupt("trie node column is missing"))?;
        self.writer
            .db
            .get_cf(&handle, hash)
            .map(|row| row.map(std::borrow::Cow::Owned))
            .map_err(|e| diagnostic_io(e, "node_get_prior_prepared", column, "trie_node"))
    }

    fn value(&self, key: [u8; 32]) -> Result<Option<Vec<u8>>, ConcreteReadError> {
        let prefix = match self.address {
            Some(address) => storage_prefix_for_path(address, key),
            None => key,
        };
        self.value_for_prefix(prefix)
    }
}

impl PhysicalTrieStore for PreparedTrieStore<'_> {
    fn identity(&self) -> ConcreteStateIdentity {
        self.identity
    }

    fn node(&self, column: &str, hash: [u8; 32]) -> Result<Option<Vec<u8>>, ConcreteReadError> {
        self.node_bytes(column, &hash)
            .map(|v| v.map(std::borrow::Cow::into_owned))
    }
    fn node_bytes<'a>(
        &'a self,
        column: &str,
        hash: &'a [u8; 32],
    ) -> Result<Option<std::borrow::Cow<'a, [u8]>>, ConcreteReadError> {
        <Self as TrieWriteStore>::node(self, column, hash)
    }

    fn value(
        &self,
        column: &str,
        prefix: [u8; 32],
        period: FinalChainBlockNumber,
    ) -> Result<Option<SelectedVersion>, ConcreteReadError> {
        self.proof_value(column, &versioned_key(prefix, period))
            .map(|selected| {
                selected.map(|value| SelectedVersion {
                    value: value.into_owned(),
                })
            })
    }
    fn proof_value<'a>(
        &'a self,
        column: &str,
        key: &'a [u8; 40],
    ) -> Result<Option<std::borrow::Cow<'a, [u8]>>, ConcreteReadError> {
        if column != self.value_column || key[32..] != self.identity.period.as_u64().to_be_bytes() {
            return Err(corrupt("trie proof requested an unexpected value view"));
        }
        self.version_bytes(key)
    }
}

fn select_version(
    db: &DB,
    column: &str,
    prefix: [u8; 32],
    period: FinalChainBlockNumber,
) -> Result<Option<Vec<u8>>, ConcreteReadError> {
    let handle = db
        .cf_handle(column)
        .ok_or_else(|| corrupt(format!("value column family {column:?} is missing")))?;
    let target = versioned_key(prefix, period);
    let mut iterator = db.raw_iterator_cf(&handle);
    iterator.seek_for_prev(target);
    let Some((key, value)) = iterator.item() else {
        iterator.status().map_err(|error| {
            diagnostic_io(
                error,
                "history_seek_next_prior_prepared",
                column,
                "versioned_value",
            )
        })?;
        return Ok(None);
    };
    if key.len() != 40 || key[..32] != prefix {
        return Ok(None);
    }
    Ok(Some(value.to_vec()))
}

fn replace_storage_root(
    record: &mut ConcreteAccountRecord,
    storage_root: Option<[u8; 32]>,
) -> Result<(), ConcreteReadError> {
    validate_record(record)?;
    // Short legacy roots must still expand to 32 bytes when present.
    if storage_root.is_none() && record.account.storage_root.is_none() {
        record.physical_rlp.shrink_to_fit();
        return Ok(());
    }
    let rlp = Rlp::new(&record.physical_rlp);
    let mut stream = RlpStream::new_list(5);
    stream.append_raw(rlp.at(0).map_err(corrupt)?.as_raw(), 1);
    stream.append_raw(rlp.at(1).map_err(corrupt)?.as_raw(), 1);
    match storage_root {
        Some(root) => stream.append(&root.as_slice()),
        None => stream.append_empty_data(),
    };
    stream.append_raw(rlp.at(3).map_err(corrupt)?.as_raw(), 1);
    stream.append_raw(rlp.at(4).map_err(corrupt)?.as_raw(), 1);
    *record = decode_physical_account(&stream.out())?;
    Ok(())
}

fn validate_record(record: &ConcreteAccountRecord) -> Result<(), ConcreteReadError> {
    if super::codec::decode_account_fields(&record.physical_rlp)? != record.account {
        return Err(corrupt(
            "account fields do not match preserved physical RLP",
        ));
    }
    Ok(())
}

fn validate_storage_value(value: &Option<Vec<u8>>) -> Result<(), ConcreteReadError> {
    if matches!(value, Some(value) if value.is_empty()) {
        return Err(corrupt(
            "empty live storage bytes must use a delete mutation",
        ));
    }
    Ok(())
}

fn normalize_code_insertions(
    insertions: Vec<ConcreteCodeInsertion>,
) -> Result<BTreeMap<[u8; 32], Vec<u8>>, ConcreteReadError> {
    let mut code_changes = BTreeMap::new();
    for insertion in insertions {
        if keccak256(&insertion.code) != insertion.code_hash {
            return Err(corrupt("code bytes do not match their Keccak-256 key"));
        }
        if code_changes
            .insert(insertion.code_hash, insertion.code)
            .is_some()
        {
            return Err(corrupt("duplicate code insertion"));
        }
    }
    Ok(code_changes)
}

fn merge_prepared_row(
    base: Option<&PreparedConcreteState>,
    rows: &mut BTreeMap<RowKey, Vec<u8>>,
    column: &'static str,
    key: Vec<u8>,
    value: Vec<u8>,
) -> Result<(), ConcreteReadError> {
    let row = RowKey {
        column,
        key: key.into(),
    };
    if matches!(column, "1" | "2" | "4")
        && let Some(previous) = rows
            .get(&row)
            .or_else(|| base.and_then(|state| state.lookup(&row)))
    {
        if previous != &value {
            return Err(corrupt(
                "prepared content-addressed rows contain a key conflict",
            ));
        }
        return Ok(());
    }
    rows.insert(row, value);
    Ok(())
}

fn open_existing_database(path: &Path, read_only: bool) -> Result<DB, ConcreteReadError> {
    let mut options = Options::default();
    options.create_if_missing(false);
    options.create_missing_column_families(false);
    let columns = DB::list_cf(&options, path).map_err(|e| io_error(e, "writer_list_columns"))?;
    let descriptors = columns
        .iter()
        .map(|name| ColumnFamilyDescriptor::new(name, Options::default()));
    if read_only {
        DB::open_cf_descriptors_read_only(&options, path, descriptors, false)
            .map_err(|e| io_error(e, "writer_open_read_only"))
    } else {
        DB::open_cf_descriptors(&options, path, descriptors).map_err(|e| io_error(e, "writer_open"))
    }
    .and_then(super::latest_views::check_columns)
}

fn current_identity(db: &DB) -> Result<ConcreteStateIdentity, ConcreteReadError> {
    let bytes = db
        .get_pinned(DESCRIPTOR_KEY)
        .map_err(|e| diagnostic_io(e, "descriptor_get_prior_prepared", "default", "descriptor"))?
        .ok_or_else(|| corrupt("concrete descriptor is missing"))?;
    decode_descriptor(&bytes)
}

pub(super) fn encode_descriptor(identity: ConcreteStateIdentity) -> Vec<u8> {
    let mut stream = RlpStream::new_list(2);
    stream.append(&identity.period.as_u64());
    stream.append(&identity.state_root.as_slice());
    stream.out().to_vec()
}

pub(super) fn io(error: impl std::fmt::Display) -> ConcreteReadError {
    ConcreteReadError::Io(error.to_string())
}

#[cfg(test)]
mod tests;
