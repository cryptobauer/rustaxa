//! Creation, loading, and inspection of durable lifecycle metadata.

use super::*;

impl ConcreteStateLifecycle {
    #[cfg(feature = "production_integration_test")]
    pub fn integration_database_image(
        &self,
    ) -> anyhow::Result<crate::integration_inspection::DatabaseImage> {
        let db = &self.writer.db;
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
    /// Exclusively creates a new database directory, computes the real period-0
    /// root from `genesis`, generates a nonzero database identity, and installs
    /// rows, descriptor, generation-0 provenance, and catalog in one synchronous
    /// batch. Existing paths are never opened or removed. A failed creation is
    /// retained for inspection.
    pub fn create_fresh_exclusive(
        path: impl AsRef<Path>,
        chain_id: [u8; 32],
        genesis: ConcreteStateMutationBatch,
        genesis_catalog: Vec<ConcreteStorageSlot>,
    ) -> Result<Self, ConcreteReadError> {
        Self::create_initial_exclusive(
            path.as_ref(),
            chain_id,
            genesis,
            genesis_catalog,
            FinalChainBlockNumber::GENESIS,
        )
    }

    /// Exclusively initializes a declared synthetic fixture at its first retained
    /// coordinate. The incremental writer computes the root from complete logical
    /// inputs; this API accepts no expected root, existing database or execution
    /// marker. Generation zero identifies initialization, not executed history.
    ///
    /// This test seam cannot qualify imported or production state. The fixture
    /// owner must authenticate its inventory and paired native/header/scheduler
    /// facts, then execute each subsequent retained period through normal owners.
    #[cfg(feature = "synthetic-fixtures")]
    pub fn create_synthetic_exclusive(
        path: impl AsRef<Path>,
        chain_id: [u8; 32],
        period: FinalChainBlockNumber,
        state: ConcreteStateMutationBatch,
        catalog: Vec<ConcreteStorageSlot>,
    ) -> Result<Self, ConcreteReadError> {
        if period.is_genesis() {
            return Err(corrupt(
                "synthetic nonzero initialization requires a nonzero period",
            ));
        }
        Self::create_initial_exclusive(path.as_ref(), chain_id, state, catalog, period)
    }

    fn create_initial_exclusive(
        path: &Path,
        chain_id: [u8; 32],
        genesis: ConcreteStateMutationBatch,
        mut genesis_catalog: Vec<ConcreteStorageSlot>,
        period: FinalChainBlockNumber,
    ) -> Result<Self, ConcreteReadError> {
        if chain_id == [0; 32] {
            return Err(corrupt("fresh concrete chain identity is zero"));
        }
        std::fs::create_dir(path).map_err(io)?;
        let mut options = Options::default();
        options.create_if_missing(true);
        options.create_missing_column_families(true);
        let descriptors = REQUIRED_COLUMNS
            .iter()
            .map(|name| ColumnFamilyDescriptor::new(*name, Options::default()));
        let db = DB::open_cf_descriptors(&options, path, descriptors).map_err(io)?;
        let writer = ConcreteStateWriter::from_fresh_database(db, path.to_path_buf());
        let prepared = if period.is_genesis() {
            writer.prepare_genesis(genesis)?
        } else {
            #[cfg(feature = "synthetic-fixtures")]
            {
                writer.prepare_synthetic_initial_state(period, genesis)?
            }
            #[cfg(not(feature = "synthetic-fixtures"))]
            {
                return Err(corrupt("nonzero initialization requires fixture support"));
            }
        };
        let database_id = random_database_id()?;
        let identity = FinalChainConcreteIdentity {
            policy_version: FINAL_CHAIN_CONCRETE_PROJECTION_VERSION,
            database_id,
            chain_id,
        };
        genesis_catalog.sort_unstable();
        genesis_catalog.dedup();
        let catalog_rlp = encode_concrete_storage_catalog(genesis_catalog.iter().copied());
        let catalog_hash = concrete_state_bytes_digest(&catalog_rlp);
        let committed = prepared.next_identity();
        let provenance = FinalChainConcreteStateProvenance {
            identity,
            generation: 0,
            plan_hash: [0; 32],
            committed_state: lifecycle_state(committed),
            transactions_hash: [0; 32],
            rewards_hash: [0; 32],
            projection_hash: [0; 32],
            catalog_hash,
        };
        let provenance_rlp = encode_concrete_state_provenance(&provenance);
        // Decode the generated bytes through the strict shared codec before any
        // lifecycle metadata becomes durable.
        decode_concrete_state_provenance(&provenance_rlp).map_err(corrupt)?;

        let mut batch = WriteBatch::default();
        writer.append_prepared_contents(&prepared, &mut batch, true)?;
        super::super::latest_views::append(&writer.db, &prepared, &mut batch, true)?;
        batch.put(DESCRIPTOR_KEY, encode_descriptor(committed));
        batch.put(PROVENANCE_KEY, &provenance_rlp);
        batch.put(CATALOG_KEY, &catalog_rlp);
        write_sync(&writer.db, batch)?;
        drop(writer);
        Self::open(path, chain_id, committed)
    }

    /// Opens an existing lifecycle database at the exact expected chain and
    /// descriptor. Provenance, catalog, and any pending marker are decoded and
    /// cross-checked; pending recovery facts are returned, never discarded.
    pub fn open(
        path: impl AsRef<Path>,
        expected_chain_id: [u8; 32],
        expected_committed: ConcreteStateIdentity,
    ) -> Result<Self, ConcreteReadError> {
        let writer = ConcreteStateWriter::open(path, expected_committed)?;
        Self::from_writer(writer, expected_chain_id, expected_committed)
    }

    pub(super) fn from_writer(
        writer: ConcreteStateWriter,
        chain_id: [u8; 32],
        committed: ConcreteStateIdentity,
    ) -> Result<Self, ConcreteReadError> {
        let loaded = load_lifecycle(&writer.db, chain_id, Some(committed))?;
        Ok(Self {
            imported_anchor: loaded.imported_anchor,
            writer,
            provenance: loaded.provenance,
            provenance_rlp: loaded.provenance_rlp,
            catalog: loaded.catalog,
            catalog_rlp: loaded.catalog_rlp,
            pending: loaded.pending,
            pending_rlp: loaded.pending_rlp,
            intermediate_content: BTreeMap::new(),
            observer_prepared: None,
            legacy_prepared: false,
            poisoned: false,
        })
    }

    /// Restores upstream latest-value columns after primary publication recovery.
    pub fn initialize_latest_views(&mut self) -> Result<(), ConcreteReadError> {
        if self.pending.is_some() || self.poisoned {
            return Err(corrupt(
                "latest trie values require a clean publication head",
            ));
        }
        super::super::latest_views::initialize(
            &self.writer.db,
            self.writer.identity().period.as_u64(),
        )
    }

    /// Inspects an existing concrete database through RocksDB's read-only API
    /// without requiring an application-supplied expected root.
    /// No writable owner may be open for this path during inspection. The observed
    /// descriptor must pair exactly with canonical provenance and catalog for
    /// `expected_chain_id`; any pending marker must extend that descriptor.
    /// This reports recovery facts only and never creates, repairs, adopts, or
    /// publishes the database.
    pub fn inspect_existing(
        path: impl AsRef<Path>,
        expected_chain_id: [u8; 32],
    ) -> Result<ConcreteLifecycleObservation, ConcreteReadError> {
        let db = open_inspection(path.as_ref())?;
        observation(&db, expected_chain_id)
    }

    /// Reports the descriptor and any older checkpoint that needs primary authentication.
    pub fn inspect_startup(
        path: impl AsRef<Path>,
        expected_chain_id: [u8; 32],
    ) -> Result<ConcreteStoreState, ConcreteReadError> {
        let db = open_inspection(path.as_ref())?;
        if adoption::is_unmanaged(&db)? {
            return Ok(ConcreteStoreState::Taraxa(read_descriptor(&db)?));
        }
        if let Some(candidate) = adoption::candidate(&db, expected_chain_id)? {
            return Ok(ConcreteStoreState::Reanchor {
                committed: candidate.committed,
                previous: candidate.previous,
            });
        }
        observation(&db, expected_chain_id)
            .map(Box::new)
            .map(ConcreteStoreState::Rustaxa)
    }
}

fn open_inspection(path: &Path) -> Result<DB, ConcreteReadError> {
    let mut options = Options::default();
    options.create_if_missing(false);
    options.create_missing_column_families(false);
    let columns = DB::list_cf(&options, path).map_err(|e| io_error(e, "lifecycle_list_columns"))?;
    let descriptors = columns
        .iter()
        .map(|name| ColumnFamilyDescriptor::new(name, Options::default()));
    DB::open_cf_descriptors_read_only(&options, path, descriptors, false)
        .map_err(|e| io_error(e, "lifecycle_open_read_only"))
        .and_then(super::super::latest_views::check_columns)
}

pub(super) fn observation(
    db: &DB,
    chain_id: [u8; 32],
) -> Result<ConcreteLifecycleObservation, ConcreteReadError> {
    let loaded = load_lifecycle(db, chain_id, None)?;
    Ok(ConcreteLifecycleObservation {
        imported_anchor: loaded.imported_anchor,
        identity: loaded.provenance.identity,
        committed: loaded.committed,
        generation: loaded.provenance.generation,
        provenance_rlp: loaded.provenance_rlp,
        catalog_rlp: loaded.catalog_rlp,
        pending_marker_rlp: loaded.pending_rlp,
    })
}

pub(super) fn read_descriptor(db: &DB) -> Result<ConcreteStateIdentity, ConcreteReadError> {
    let descriptor_rlp = required_default(db, DESCRIPTOR_KEY, "descriptor", "descriptor_get")?;
    let committed = decode_descriptor(&descriptor_rlp)?;
    if encode_descriptor(committed) != descriptor_rlp {
        return Err(corrupt(
            "concrete lifecycle descriptor is not canonical RLP",
        ));
    }
    Ok(committed)
}

fn load_lifecycle(
    db: &DB,
    expected_chain_id: [u8; 32],
    expected_committed: Option<ConcreteStateIdentity>,
) -> Result<LoadedLifecycle, ConcreteReadError> {
    let committed = read_descriptor(db)?;
    if let Some(expected) = expected_committed
        && committed != expected
    {
        return Err(ConcreteReadError::IdentityMismatch {
            expected,
            observed: committed,
        });
    }

    let provenance_rlp = required_default(db, PROVENANCE_KEY, "provenance", "provenance_get")?;
    let provenance = decode_concrete_state_provenance(&provenance_rlp).map_err(corrupt)?;
    if provenance.identity.chain_id != expected_chain_id {
        return Err(corrupt("concrete lifecycle chain identity mismatch"));
    }
    if concrete_identity(provenance.committed_state) != committed {
        return Err(corrupt(
            "concrete lifecycle provenance does not match the committed descriptor",
        ));
    }

    let imported_anchor = adoption::read_anchor(db, &provenance)?;
    let catalog_rlp = required_default(
        db,
        adoption::catalog_key(imported_anchor),
        "storage catalog",
        "catalog_get",
    )?;
    let catalog = decode_concrete_storage_catalog(&catalog_rlp).map_err(corrupt)?;
    if concrete_state_bytes_digest(&catalog_rlp) != provenance.catalog_hash {
        return Err(corrupt("concrete lifecycle storage catalog hash mismatch"));
    }

    let (pending, pending_rlp) = match db
        .get(PENDING_KEY)
        .map_err(|e| io_error(e, "pending_marker_get"))?
    {
        None => (None, Vec::new()),
        Some(bytes) => {
            let marker = decode_concrete_execution_marker(&bytes).map_err(corrupt)?;
            validate_marker(&provenance, &marker)?;
            (Some(marker), bytes)
        }
    };

    Ok(LoadedLifecycle {
        imported_anchor,
        provenance,
        provenance_rlp,
        catalog,
        catalog_rlp,
        pending,
        pending_rlp,
        committed,
    })
}

fn required_default(
    db: &DB,
    key: &[u8],
    label: &str,
    operation: &'static str,
) -> Result<Vec<u8>, ConcreteReadError> {
    db.get(key)
        .map_err(|e| io_error(e, operation))?
        .ok_or_else(|| {
            let error = corrupt(format!("concrete lifecycle {label} is missing"));
            diagnostic_error(&error, operation, "default", label, format_args!("{error}"));
            error
        })
}

pub(super) fn random_database_id() -> Result<[u8; 32], ConcreteReadError> {
    let mut database_id = [0_u8; 32];
    getrandom::fill(&mut database_id).map_err(io)?;
    if database_id == [0; 32] {
        return Err(corrupt("generated concrete database identity is zero"));
    }
    Ok(database_id)
}
