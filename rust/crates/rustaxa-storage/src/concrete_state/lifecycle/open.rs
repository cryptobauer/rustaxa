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

    /// Appends one explicitly declared synthetic prehistory state using the real
    /// incremental writer. This fixture-only transition is permitted only while
    /// provenance still identifies initialization and no execution is pending.
    /// It accepts no root or execution marker. Callers pair every returned root
    /// with validated native/account/header seed facts before normal execution.
    #[cfg(feature = "synthetic-fixtures")]
    pub fn initialize_synthetic_successor(
        self,
        state: ConcreteStateMutationBatch,
        mut catalog: Vec<ConcreteStorageSlot>,
    ) -> Result<Self, ConcreteReadError> {
        if self.pending.is_some()
            || self.provenance.plan_hash != [0; 32]
            || self.provenance.projection_hash != [0; 32]
            || self.provenance.transactions_hash != [0; 32]
            || self.provenance.rewards_hash != [0; 32]
            || self.provenance.committed_state.period == 0
        {
            return Err(corrupt(
                "synthetic prehistory requires an unexecuted nonzero initializer",
            ));
        }
        catalog.extend(self.catalog.iter().copied());
        catalog.sort_unstable();
        catalog.dedup();
        if state.storage.iter().any(|row| {
            !catalog.contains(&ConcreteStorageSlot {
                address: row.address,
                key: row.key.0,
            })
        }) {
            return Err(corrupt(
                "synthetic prehistory mutation is absent from its catalog",
            ));
        }
        let period = concrete_identity(self.provenance.committed_state)
            .period
            .checked_next()
            .ok_or_else(|| corrupt("synthetic prehistory period overflow"))?;
        let prepared = self.writer.prepare(period, state)?;
        let committed = prepared.next_identity();
        let mut provenance = self.provenance.clone();
        provenance.generation = provenance
            .generation
            .checked_add(1)
            .ok_or_else(|| corrupt("synthetic initialization generation overflow"))?;
        provenance.committed_state = lifecycle_state(committed);
        provenance.catalog_hash = concrete_storage_slot_catalog_hash(catalog.iter().copied());
        let provenance_rlp = encode_concrete_state_provenance(&provenance);
        decode_concrete_state_provenance(&provenance_rlp).map_err(corrupt)?;
        let catalog_rlp = encode_concrete_storage_catalog(catalog.iter().copied());
        let mut batch = WriteBatch::default();
        self.writer
            .append_prepared_contents(&prepared, &mut batch, false)?;
        batch.put(DESCRIPTOR_KEY, encode_descriptor(committed));
        batch.put(PROVENANCE_KEY, provenance_rlp);
        batch.put(CATALOG_KEY, catalog_rlp);
        write_sync(&self.writer.db, batch)?;
        let path = self.writer.path().to_path_buf();
        let chain_id = provenance.identity.chain_id;
        drop(self);
        Self::open(path, chain_id, committed)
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
        let catalog_hash = concrete_storage_slot_catalog_hash(genesis_catalog.iter().copied());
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
        let loaded = load_lifecycle(&writer.db, expected_chain_id, Some(expected_committed))?;
        Ok(Self {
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
        let path = path.as_ref();
        let mut options = Options::default();
        options.create_if_missing(false);
        options.create_missing_column_families(false);
        let columns = DB::list_cf(&options, path).map_err(io)?;
        let present = columns.iter().map(String::as_str).collect::<BTreeSet<_>>();
        for required in REQUIRED_COLUMNS {
            if !present.contains(required) {
                return Err(corrupt(format!(
                    "concrete state column family {required:?} is missing"
                )));
            }
        }
        let descriptors = columns
            .iter()
            .map(|name| ColumnFamilyDescriptor::new(name, Options::default()));
        let db =
            DB::open_cf_descriptors_read_only(&options, path, descriptors, false).map_err(io)?;
        let loaded = load_lifecycle(&db, expected_chain_id, None)?;
        Ok(ConcreteLifecycleObservation {
            identity: loaded.provenance.identity,
            committed: loaded.committed,
            generation: loaded.provenance.generation,
            provenance_rlp: loaded.provenance_rlp,
            catalog_rlp: loaded.catalog_rlp,
            pending_marker_rlp: loaded.pending_rlp,
        })
    }
}

fn load_lifecycle(
    db: &DB,
    expected_chain_id: [u8; 32],
    expected_committed: Option<ConcreteStateIdentity>,
) -> Result<LoadedLifecycle, ConcreteReadError> {
    load_lifecycle_with(|key| db.get(key), expected_chain_id, expected_committed)
}

pub(super) fn load_lifecycle_with(
    get: impl Fn(&[u8]) -> Result<Option<Vec<u8>>, rocksdb::Error>,
    expected_chain_id: [u8; 32],
    expected_committed: Option<ConcreteStateIdentity>,
) -> Result<LoadedLifecycle, ConcreteReadError> {
    let descriptor_rlp = required_default(&get, DESCRIPTOR_KEY, "descriptor")?;
    let committed = decode_descriptor(&descriptor_rlp)?;
    if encode_descriptor(committed) != descriptor_rlp {
        return Err(corrupt(
            "concrete lifecycle descriptor is not canonical RLP",
        ));
    }
    if let Some(expected) = expected_committed
        && committed != expected
    {
        return Err(ConcreteReadError::IdentityMismatch {
            expected,
            observed: committed,
        });
    }

    let provenance_rlp = required_default(&get, PROVENANCE_KEY, "provenance")?;
    let provenance = decode_concrete_state_provenance(&provenance_rlp).map_err(corrupt)?;
    if provenance.identity.chain_id != expected_chain_id {
        return Err(corrupt("concrete lifecycle chain identity mismatch"));
    }
    if concrete_identity(provenance.committed_state) != committed {
        return Err(corrupt(
            "concrete lifecycle provenance does not match the committed descriptor",
        ));
    }

    let catalog_rlp = required_default(&get, CATALOG_KEY, "storage catalog")?;
    let catalog = decode_concrete_storage_catalog(&catalog_rlp).map_err(corrupt)?;
    if concrete_storage_slot_catalog_hash(catalog.iter().copied()) != provenance.catalog_hash {
        return Err(corrupt("concrete lifecycle storage catalog hash mismatch"));
    }

    let (pending, pending_rlp) = match get(PENDING_KEY).map_err(io)? {
        None => (None, Vec::new()),
        Some(bytes) => {
            let marker = decode_concrete_execution_marker(&bytes).map_err(corrupt)?;
            validate_marker(&provenance, &marker)?;
            (Some(marker), bytes)
        }
    };

    Ok(LoadedLifecycle {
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
    get: &impl Fn(&[u8]) -> Result<Option<Vec<u8>>, rocksdb::Error>,
    key: &[u8],
    label: &str,
) -> Result<Vec<u8>, ConcreteReadError> {
    get(key)
        .map_err(io)?
        .ok_or_else(|| corrupt(format!("concrete lifecycle {label} is missing")))
}

fn random_database_id() -> Result<[u8; 32], ConcreteReadError> {
    let mut database_id = [0_u8; 32];
    getrandom::fill(&mut database_id).map_err(io)?;
    if database_id == [0; 32] {
        return Err(corrupt("generated concrete database identity is zero"));
    }
    Ok(database_id)
}
