//! Durable concrete-state staging and atomic publication primitives.
//!
//! The lifecycle stores the existing StateAPI marker, provenance, catalog, and
//! descriptor keys. It validates storage facts against application-authored
//! canonical bytes; it does not approve an execution projection or publish the
//! corresponding FinalChain application generation.

use std::collections::BTreeMap;
use std::path::Path;

use rocksdb::{ColumnFamilyDescriptor, DB, Options, WriteBatch, WriteOptions};
use rustaxa_types::FinalChainBlockNumber;
use rustaxa_types::codec::rlp::concrete_lifecycle::{
    concrete_state_bytes_digest, decode_concrete_execution_marker,
    decode_concrete_state_provenance, decode_concrete_storage_catalog,
    encode_concrete_execution_marker, encode_concrete_state_provenance,
    encode_concrete_storage_catalog,
};
use rustaxa_types::concrete_lifecycle::{
    ConcreteStorageSlot, FINAL_CHAIN_CONCRETE_PROJECTION_VERSION,
    FinalChainConcreteExecutionMarker, FinalChainConcreteIdentity, FinalChainConcreteState,
    FinalChainConcreteStateProvenance,
};
use rustaxa_types::concrete_state::{
    ConcreteAccountRecord, ConcreteRead, ConcreteReadError, ConcreteStateIdentity,
    ConcreteStateRead, ConcreteStorageKey,
};

use super::codec::{corrupt, decode_descriptor};
use super::diagnostics::{diagnostic_error, diagnostic_io, io_error};
use super::reader::ConcreteStoragePath;
use super::writer::{
    ConcreteBlockOverlayDelta, ConcreteObserverPhaseDelta, ConcreteStateMutationBatch,
    ConcreteStateWriter, PreparedConcreteState, PreparedConcreteView, REQUIRED_COLUMNS, RowKey,
    encode_descriptor,
};

pub(super) const PROVENANCE_KEY: &[u8] = b"rustaxa_concrete_state_provenance_v1";
pub(super) const PENDING_KEY: &[u8] = b"rustaxa_concrete_execution_pending_v1";
pub(super) const CATALOG_KEY: &[u8] = b"rustaxa_concrete_storage_catalog_v1";
const IMPORT_ANCHOR_KEY: &[u8] = b"rustaxa_taraxa_import_anchor_v1";
const IMPORT_CATALOG_KEY: &[u8] = b"rustaxa_taraxa_import_storage_catalog_v1";
const DESCRIPTOR_KEY: &[u8] = b"last_committed_descriptor";

/// Durable records available when an existing concrete store is opened for startup.
pub enum ConcreteStoreState {
    Taraxa(ConcreteStateIdentity),
    Reanchor {
        committed: ConcreteStateIdentity,
        previous: Option<ConcreteStateIdentity>,
    },
    Rustaxa(Box<ConcreteLifecycleObservation>),
}

/// Exact concrete database facts observed before or after one lifecycle step.
/// Bytes are preserved so FinalChain recovery can compare the StateAPI marker
/// and provenance authored for its pending publication.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConcreteLifecycleObservation {
    /// First Taraxa head owned by this lifecycle. Its catalog tracks subsequent native writes.
    pub imported_anchor: Option<ConcreteStateIdentity>,
    pub identity: FinalChainConcreteIdentity,
    pub committed: ConcreteStateIdentity,
    pub generation: u64,
    pub provenance_rlp: Vec<u8>,
    pub catalog_rlp: Vec<u8>,
    pub pending_marker_rlp: Vec<u8>,
}

#[derive(Eq)]
struct CatalogBytes<'a>(&'a [u8]);

impl PartialEq for CatalogBytes<'_> {
    fn eq(&self, other: &Self) -> bool {
        // Account reads compare two views of the same immutable catalog.
        std::ptr::eq(self.0, other.0) || self.0 == other.0
    }
}

#[derive(Eq, PartialEq)]
pub(crate) struct BorrowedLifecycleObservation<'a> {
    imported_anchor: Option<ConcreteStateIdentity>,
    identity: FinalChainConcreteIdentity,
    pub(crate) committed: ConcreteStateIdentity,
    generation: u64,
    provenance_rlp: &'a [u8],
    catalog_rlp: CatalogBytes<'a>,
    pub(crate) pending_marker_rlp: &'a [u8],
}

/// One physical put emitted by a successful concrete commit.
#[cfg(feature = "synthetic-fixtures")]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConcreteCommittedPut {
    column: &'static str,
    key: Vec<u8>,
    value: Vec<u8>,
    intermediate: bool,
}
#[cfg(feature = "synthetic-fixtures")]
impl ConcreteCommittedPut {
    pub fn column(&self) -> &str {
        self.column
    }
    pub fn key(&self) -> &[u8] {
        &self.key
    }
    pub fn value(&self) -> &[u8] {
        &self.value
    }
    pub fn intermediate(&self) -> bool {
        self.intermediate
    }
}
/// Sealed observations of the batch that completed its synchronous write.
#[cfg(feature = "synthetic-fixtures")]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConcreteCommittedReceipt {
    identity: FinalChainConcreteIdentity,
    prior: ConcreteStateIdentity,
    next: ConcreteStateIdentity,
    generation: u64,
    puts: Vec<ConcreteCommittedPut>,
}
#[cfg(feature = "synthetic-fixtures")]
impl ConcreteCommittedReceipt {
    pub fn identity(&self) -> FinalChainConcreteIdentity {
        self.identity
    }
    pub fn prior(&self) -> ConcreteStateIdentity {
        self.prior
    }
    pub fn next(&self) -> ConcreteStateIdentity {
        self.next
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn puts(&self) -> &[ConcreteCommittedPut] {
        &self.puts
    }
}

#[cfg(feature = "synthetic-fixtures")]
fn concrete_committed_receipt(
    identity: FinalChainConcreteIdentity,
    prior: ConcreteStateIdentity,
    next: ConcreteStateIdentity,
    generation: u64,
    intermediate: &BTreeMap<RowKey, Vec<u8>>,
    rows: &BTreeMap<RowKey, Vec<u8>>,
) -> ConcreteCommittedReceipt {
    let puts = intermediate
        .iter()
        .map(|(row, value)| (row, value, true))
        .chain(rows.iter().map(|(row, value)| (row, value, false)))
        .map(|(row, value, intermediate)| ConcreteCommittedPut {
            column: row.column,
            key: row.key.to_vec(),
            value: value.clone(),
            intermediate,
        })
        .collect();
    ConcreteCommittedReceipt {
        identity,
        prior,
        next,
        generation,
        puts,
    }
}

/// Application-approved facts required for one atomic concrete database commit.
/// Storage independently checks these hashes, exact canonical lifecycle bytes,
/// prepared root, generation lineage, and monotonic catalog before writing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConcreteCommitApproval {
    pub marker_rlp: Vec<u8>,
    pub provenance_rlp: Vec<u8>,
    pub catalog_rlp: Vec<u8>,
    pub projection_hash: [u8; 32],
    pub catalog_hash: [u8; 32],
}

/// One exact account row emitted by a successful ordered observer phase.
/// A tombstone records an actual main-trie deletion. `Absent` is never emitted
/// as a change because a missing-path delete is a no-op.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConcreteObserverAccountChange {
    pub address: [u8; 20],
    pub account: ConcreteRead<ConcreteAccountRecord>,
}

/// Sealed result of one successful ordered observer phase.
///
/// The public identity and account rows can feed application projection. Private
/// writer and sequence fields prevent a result from selecting another lifecycle,
/// marker, or phase for a prepared read or final commit.
#[derive(Debug)]
pub struct ConcreteObserverPhaseOutput {
    identity: ConcreteStateIdentity,
    accounts: Vec<ConcreteObserverAccountChange>,
    writer_id: u64,
    sequence: u64,
}

impl ConcreteObserverPhaseOutput {
    /// Returns the root and period derived after this exact observer phase.
    pub fn identity(&self) -> ConcreteStateIdentity {
        self.identity
    }

    /// Borrows exact physical account rows changed by this phase.
    pub fn changed_accounts(&self) -> &[ConcreteObserverAccountChange] {
        &self.accounts
    }
}

/// Isolated ordered preparation borrowed from one clean lifecycle.
/// No phase changes the live writer sequence or the durable execution marker.
pub struct ConcreteTransitionBuilder<'owner> {
    imported: bool,
    owner: &'owner ConcreteStateWriter,
    writer: super::writer::ConcreteTransitionWriter,
    provenance: FinalChainConcreteStateProvenance,
    next_period: FinalChainBlockNumber,
    overlay_transaction_checkpoint: Option<ConcreteStateIdentity>,
    failed: bool,
}

/// A sealed transition for one exact source and canonical execution marker.
/// This value grants no application publication authority.
///
/// ```compile_fail
/// use rustaxa_storage::{PreparedConcreteState, PreparedConcreteTransition};
/// fn cannot_convert(raw: PreparedConcreteState) -> PreparedConcreteTransition {
///     raw.into()
/// }
/// ```
/// ```compile_fail
/// use rustaxa_storage::{ConcreteStateLifecycle, PreparedConcreteState};
/// fn cannot_import(owner: &mut ConcreteStateLifecycle, raw: PreparedConcreteState) {
///     owner.consume_prepared_transition(raw).unwrap();
/// }
/// ```
pub struct PreparedConcreteTransition {
    prepared: super::writer::SealedConcreteTransition,
    provenance: FinalChainConcreteStateProvenance,
    marker_rlp: Vec<u8>,
    overlay_transaction_checkpoint: Option<ConcreteStateIdentity>,
    accounts: Vec<ConcreteObserverAccountChange>,
}

/// A validated import retained before the first durable publication write.
pub struct CertifiedConcreteCommit {
    pub(crate) prior: ConcreteLifecycleObservation,
    pub(crate) approval: ConcreteCommitApproval,
    prepared: PreparedConcreteState,
}

impl CertifiedConcreteCommit {
    pub fn prior(&self) -> &ConcreteLifecycleObservation {
        &self.prior
    }
    pub fn next_identity(&self) -> ConcreteStateIdentity {
        self.prepared.next_identity()
    }
    pub fn approval(&self) -> &ConcreteCommitApproval {
        &self.approval
    }
}

fn transition_phase_output(prepared: &PreparedConcreteState) -> ConcreteObserverPhaseOutput {
    let (writer_id, sequence) = prepared.token();
    ConcreteObserverPhaseOutput {
        identity: prepared.next_identity(),
        accounts: prepared
            .changed_accounts()
            .iter()
            .map(|(address, account)| ConcreteObserverAccountChange {
                address: *address,
                account: account.clone(),
            })
            .collect(),
        writer_id,
        sequence,
    }
}

/// One opened concrete lifecycle generation. The contained writer and its
/// prepared rows remain private so callers cannot bypass marker/provenance
/// validation on the atomic commit path.
pub struct ConcreteStateLifecycle {
    imported_anchor: Option<ConcreteStateIdentity>,
    writer: ConcreteStateWriter,
    provenance: FinalChainConcreteStateProvenance,
    provenance_rlp: Vec<u8>,
    catalog: Vec<ConcreteStorageSlot>,
    catalog_rlp: Vec<u8>,
    pending: Option<FinalChainConcreteExecutionMarker>,
    pending_rlp: Vec<u8>,
    intermediate_content: BTreeMap<RowKey, Vec<u8>>,
    observer_prepared: Option<PreparedConcreteState>,
    legacy_prepared: bool,
    poisoned: bool,
}

struct LoadedLifecycle {
    imported_anchor: Option<ConcreteStateIdentity>,
    provenance: FinalChainConcreteStateProvenance,
    provenance_rlp: Vec<u8>,
    catalog: Vec<ConcreteStorageSlot>,
    catalog_rlp: Vec<u8>,
    pending: Option<FinalChainConcreteExecutionMarker>,
    pending_rlp: Vec<u8>,
    committed: ConcreteStateIdentity,
}

mod adoption;
mod dpos_config;
#[cfg(feature = "synthetic-fixtures")]
pub(super) use adoption::is_unmanaged;
mod commit;
mod open;
mod preparation;
mod transition;

impl ConcreteStateLifecycle {
    /// Returns exact persisted lifecycle facts without changing marker or head.
    /// A prior marker write error makes durability ambiguous, so a poisoned
    /// handle refuses observations until the caller drops and reopens it.
    pub fn observation(&self) -> Result<ConcreteLifecycleObservation, ConcreteReadError> {
        let view = self.borrow_observation()?;
        Ok(ConcreteLifecycleObservation {
            imported_anchor: view.imported_anchor,
            identity: view.identity,
            committed: view.committed,
            generation: view.generation,
            provenance_rlp: view.provenance_rlp.to_vec(),
            catalog_rlp: view.catalog_rlp.0.to_vec(),
            pending_marker_rlp: view.pending_marker_rlp.to_vec(),
        })
    }

    pub(crate) fn borrow_observation(
        &self,
    ) -> Result<BorrowedLifecycleObservation<'_>, ConcreteReadError> {
        self.ensure_usable()?;
        Ok(BorrowedLifecycleObservation {
            imported_anchor: self.imported_anchor,
            identity: self.provenance.identity,
            committed: concrete_identity(self.provenance.committed_state),
            generation: self.provenance.generation,
            provenance_rlp: &self.provenance_rlp,
            catalog_rlp: CatalogBytes(&self.catalog_rlp),
            pending_marker_rlp: &self.pending_rlp,
        })
    }

    /// Creates a source for reads pinned to this database and a FinalChain descriptor.
    pub fn reader_source(&self) -> super::reader::ConcreteStateReaderSource {
        super::reader::ConcreteStateReaderSource::new(self.writer.db.clone())
    }

    /// Borrows the immutable prior-generation read port over this same RocksDB
    /// handle. It never exposes prepared overlay rows.
    pub fn prior_reader(&self) -> &dyn ConcreteStateRead {
        &self.writer
    }

    pub(crate) fn prior_account_with_proofs(
        &self,
        address: [u8; 20],
        proofs: &mut super::writer::PriorAccountProofs,
    ) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError> {
        self.writer.prior_account_with_proofs(address, proofs)
    }

    /// Borrows clean committed state for private ordered execution preparation.
    /// The borrow prevents lifecycle writes; probe preparation uses independent
    /// sequence state and cannot expose rows or a publication capability.
    pub fn borrow_execution_probe(
        &self,
    ) -> Result<super::writer::BorrowedConcreteExecutionProbe<'_>, ConcreteReadError> {
        self.ensure_usable()?;
        if self.pending.is_some()
            || !self.pending_rlp.is_empty()
            || self.observer_prepared.is_some()
            || self.legacy_prepared
            || !self.intermediate_content.is_empty()
        {
            return Err(corrupt(
                "execution probe requires a clean concrete lifecycle",
            ));
        }
        super::writer::BorrowedConcreteExecutionProbe::from_owner(&self.writer)
    }

    /// Returns the committed identity if no execution is pending.
    pub(crate) fn clean_committed_identity(
        &self,
    ) -> Result<ConcreteStateIdentity, ConcreteReadError> {
        self.ensure_usable()?;
        if self.pending.is_some() {
            return Err(corrupt("concrete execution is pending"));
        }
        Ok(concrete_identity(self.provenance.committed_state))
    }

    /// Opens retained logical-proof access while pinning the durable descriptor.
    /// The caller must independently bind the historical identity to a finalized header.
    pub fn open_retained_checkpoint(
        &self,
        historical: ConcreteStateIdentity,
    ) -> Result<super::reader::ConcreteCheckpointReaders, ConcreteReadError> {
        self.ensure_usable()?;
        let snapshot = super::snapshot::OwnedSnapshot::new(self.writer.db.clone())?;
        let committed = concrete_identity(self.provenance.committed_state);
        let pending = self.pending.as_ref().map(|_| self.pending_rlp.as_slice());
        // These exact bytes have already passed the lifecycle checks at open or commit.
        for (key, expected) in [
            (PROVENANCE_KEY, Some(self.provenance_rlp.as_slice())),
            (
                adoption::catalog_key(self.imported_anchor),
                Some(self.catalog_rlp.as_slice()),
            ),
            (PENDING_KEY, pending),
        ] {
            if snapshot.get_pinned(key).map_err(io)?.as_deref() != expected {
                return Err(corrupt("concrete lifecycle snapshot metadata mismatch"));
            }
        }
        let owner = super::reader::ReadOwner::Snapshot(snapshot);
        let retained = if historical == committed {
            vec![committed]
        } else {
            vec![committed, historical]
        };
        super::reader::ConcreteCheckpointReaders::from_owner(owner, committed, retained)
    }

    /// Verifies logical storage membership at the lifecycle's prior identity.
    ///
    /// Prepared overlay rows are excluded. This result is separate from raw
    /// storage history. Missing or invalid proof dependencies return errors.
    pub fn verify_prior_storage_path(
        &self,
        address: [u8; 20],
        key: ConcreteStorageKey,
    ) -> Result<ConcreteStoragePath, ConcreteReadError> {
        self.writer.verify_prior_storage_path(address, key)
    }

    fn ensure_usable(&self) -> Result<(), ConcreteReadError> {
        if self.poisoned {
            return Err(corrupt(
                "concrete lifecycle write outcome is uncertain; drop and reopen",
            ));
        }
        Ok(())
    }
}
fn validate_marker(
    provenance: &FinalChainConcreteStateProvenance,
    marker: &FinalChainConcreteExecutionMarker,
) -> Result<(), ConcreteReadError> {
    if marker.identity != provenance.identity
        || marker.generation
            != provenance
                .generation
                .checked_add(1)
                .ok_or_else(|| corrupt("concrete lifecycle generation overflow"))?
        || marker.prior_state != provenance.committed_state
    {
        return Err(corrupt("concrete execution marker lineage mismatch"));
    }
    Ok(())
}

fn lifecycle_state(identity: ConcreteStateIdentity) -> FinalChainConcreteState {
    FinalChainConcreteState {
        period: identity.period.as_u64(),
        root: identity.state_root,
    }
}

fn concrete_identity(state: FinalChainConcreteState) -> ConcreteStateIdentity {
    ConcreteStateIdentity {
        period: FinalChainBlockNumber::new(state.period),
        state_root: state.root,
    }
}

fn write_sync(db: &DB, batch: WriteBatch) -> Result<(), ConcreteReadError> {
    let mut options = WriteOptions::default();
    options.set_sync(true);
    db.write_opt(batch, &options).map_err(io)
}

fn io(error: impl std::fmt::Display) -> ConcreteReadError {
    ConcreteReadError::Io(error.to_string())
}

#[cfg(test)]
mod tests;
