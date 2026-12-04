//! Start Rustaxa publication at an authenticated Taraxa head.

use super::*;

pub(super) fn catalog_key(anchor: Option<ConcreteStateIdentity>) -> &'static [u8] {
    if anchor.is_some() {
        IMPORT_CATALOG_KEY
    } else {
        CATALOG_KEY
    }
}

pub(in crate::concrete_state) fn is_unmanaged(db: &DB) -> Result<bool, ConcreteReadError> {
    for key in [
        PROVENANCE_KEY,
        CATALOG_KEY,
        PENDING_KEY,
        IMPORT_ANCHOR_KEY,
        IMPORT_CATALOG_KEY,
    ] {
        if db.get_pinned(key).map_err(io)?.is_some() {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) fn read_anchor(
    db: &DB,
    provenance: &FinalChainConcreteStateProvenance,
) -> Result<Option<ConcreteStateIdentity>, ConcreteReadError> {
    let Some(bytes) = db.get(IMPORT_ANCHOR_KEY).map_err(io)? else {
        if db.get_pinned(IMPORT_CATALOG_KEY).map_err(io)?.is_some() {
            return Err(corrupt("concrete import catalog is missing its anchor"));
        }
        return Ok(None);
    };
    if db.get_pinned(CATALOG_KEY).map_err(io)?.is_some() {
        return Err(corrupt("concrete import has a conflicting genesis catalog"));
    }
    let initial = decode_concrete_state_provenance(&bytes).map_err(corrupt)?;
    validate_anchor(&initial, provenance).map(Some)
}

fn validate_anchor(
    initial: &FinalChainConcreteStateProvenance,
    provenance: &FinalChainConcreteStateProvenance,
) -> Result<ConcreteStateIdentity, ConcreteReadError> {
    let anchor = concrete_identity(initial.committed_state);
    if initial != &initial_provenance(provenance.identity, anchor)
        || anchor.period.as_u64().checked_add(provenance.generation)
            != Some(provenance.committed_state.period)
        || (provenance.generation == 0 && provenance != initial)
    {
        return Err(corrupt("inconsistent concrete import lineage"));
    }
    Ok(anchor)
}

pub(super) struct Candidate {
    pub committed: ConcreteStateIdentity,
    pub previous: Option<ConcreteStateIdentity>,
    database_id: Option<[u8; 32]>,
}

pub(super) fn candidate(
    db: &DB,
    chain_id: [u8; 32],
) -> Result<Option<Candidate>, ConcreteReadError> {
    if db.get(PENDING_KEY).map_err(io)?.is_some() {
        // An execution marker always requires exact recovery from the old lifecycle.
        return Ok(None);
    }
    let committed = open::read_descriptor(db)?;
    let read = |key| -> Result<Option<FinalChainConcreteStateProvenance>, ConcreteReadError> {
        db.get(key)
            .map_err(io)?
            .map(|bytes| {
                let value = decode_concrete_state_provenance(&bytes).map_err(corrupt)?;
                if value.identity.chain_id != chain_id {
                    return Err(corrupt("concrete lifecycle chain identity mismatch"));
                }
                Ok(value)
            })
            .transpose()
    };
    let provenance = read(PROVENANCE_KEY)?;
    let anchor = read(IMPORT_ANCHOR_KEY)?;
    if let Some(initial) = &anchor {
        validate_anchor(initial, provenance.as_ref().unwrap_or(initial))?;
    }
    let prior = provenance.as_ref().or(anchor.as_ref());
    let previous = prior.map(|p| concrete_identity(p.committed_state));
    if let Some(old) = previous
        && (old.period > committed.period || (old.period == committed.period && old != committed))
    {
        return Err(corrupt(
            "concrete descriptor conflicts with lifecycle checkpoint",
        ));
    }
    let fresh_catalog = db.get_pinned(CATALOG_KEY).map_err(io)?;
    let import_catalog = db.get_pinned(IMPORT_CATALOG_KEY).map_err(io)?;
    if fresh_catalog.is_some() && (anchor.is_some() || import_catalog.is_some()) {
        return Err(corrupt("conflicting concrete storage catalogs"));
    }
    let has_expected_catalog =
        fresh_catalog.is_some() || (import_catalog.is_some() && anchor.is_some());
    if previous == Some(committed) && provenance.is_some() && has_expected_catalog {
        return Ok(None);
    }
    if let Some(bytes) = fresh_catalog.or(import_catalog) {
        decode_concrete_storage_catalog(&bytes).map_err(corrupt)?;
        if let Some(provenance) = &provenance
            && concrete_state_bytes_digest(&bytes) != provenance.catalog_hash
        {
            return Err(corrupt("concrete lifecycle storage catalog hash mismatch"));
        }
    }
    Ok(Some(Candidate {
        committed,
        previous,
        database_id: prior.map(|p| p.identity.database_id),
    }))
}

fn initial_provenance(
    identity: FinalChainConcreteIdentity,
    anchor: ConcreteStateIdentity,
) -> FinalChainConcreteStateProvenance {
    FinalChainConcreteStateProvenance {
        identity,
        committed_state: lifecycle_state(anchor),
        catalog_hash: concrete_state_bytes_digest(&encode_concrete_storage_catalog(
            std::iter::empty(),
        )),
        ..Default::default()
    }
}

impl ConcreteStateLifecycle {
    /// Starts an independent Rustaxa generation at the head checked by the application.
    /// The new catalog tracks native keys written after this anchor. Existing trie
    /// data, historical versions, and the Taraxa descriptor stay in place.
    pub fn adopt_taraxa(
        path: impl AsRef<Path>,
        chain_id: [u8; 32],
        committed: ConcreteStateIdentity,
    ) -> Result<Self, ConcreteReadError> {
        if chain_id == [0; 32] || committed.period.is_genesis() {
            return Err(corrupt(
                "concrete import requires a chain identity and nonzero head",
            ));
        }
        let writer = ConcreteStateWriter::open(path, committed)?;
        if open::read_descriptor(&writer.db)? != committed || !is_unmanaged(&writer.db)? {
            return Err(corrupt(
                "concrete import requires an unmanaged Taraxa descriptor",
            ));
        }
        Self::install_anchor(writer, chain_id, committed, None)
    }

    /// Rebuilds a clean lifecycle from primary-authenticated heads. The application
    /// must first exclude outstanding primary publication records and authenticate
    /// the chain, both checkpoints, and any existing primary pairing.
    pub fn reanchor_taraxa(
        path: impl AsRef<Path>,
        chain_id: [u8; 32],
        primary_head: ConcreteStateIdentity,
        primary_previous: Option<ConcreteStateIdentity>,
        paired_database_id: Option<[u8; 32]>,
    ) -> Result<Self, ConcreteReadError> {
        if chain_id == [0; 32] || paired_database_id == Some([0; 32]) {
            return Err(corrupt("invalid concrete re-enrollment identity"));
        }
        let writer = ConcreteStateWriter::open(path, primary_head)?;
        if writer.db.get(PENDING_KEY).map_err(io)?.is_some() {
            return Err(corrupt(
                "concrete re-enrollment has a pending execution marker",
            ));
        }
        let (previous, database_id) = match candidate(&writer.db, chain_id)? {
            Some(state) => (state.previous, state.database_id),
            None => {
                let observed = open::observation(&writer.db, chain_id)?;
                (
                    Some(observed.committed),
                    Some(observed.identity.database_id),
                )
            }
        };
        if previous != primary_previous {
            return Err(corrupt(
                "concrete checkpoint differs from authenticated primary history",
            ));
        }
        if let (Some(stored), Some(paired)) = (database_id, paired_database_id)
            && stored != paired
        {
            return Err(corrupt("concrete lifecycle database pairing mismatch"));
        }
        Self::install_anchor(
            writer,
            chain_id,
            primary_head,
            database_id.or(paired_database_id),
        )
    }

    fn install_anchor(
        writer: ConcreteStateWriter,
        chain_id: [u8; 32],
        committed: ConcreteStateIdentity,
        database_id: Option<[u8; 32]>,
    ) -> Result<Self, ConcreteReadError> {
        writer.account([0; 20])?;
        writer.check_published_versions()?;
        let identity = FinalChainConcreteIdentity {
            policy_version: FINAL_CHAIN_CONCRETE_PROJECTION_VERSION,
            database_id: match database_id {
                Some(id) => id,
                None => open::random_database_id()?,
            },
            chain_id,
        };
        let bytes = encode_concrete_state_provenance(&initial_provenance(identity, committed));
        let mut batch = WriteBatch::default();
        batch.delete(CATALOG_KEY);
        batch.put(IMPORT_ANCHOR_KEY, &bytes);
        batch.put(PROVENANCE_KEY, &bytes);
        batch.put(
            IMPORT_CATALOG_KEY,
            encode_concrete_storage_catalog(std::iter::empty()),
        );
        write_sync(&writer.db, batch)?;
        Self::from_writer(writer, chain_id, committed)
    }
}
