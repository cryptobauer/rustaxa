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
        if db.get(key).map_err(io)?.is_some() {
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
        if db.get(IMPORT_CATALOG_KEY).map_err(io)?.is_some() {
            return Err(corrupt("concrete import catalog is missing its anchor"));
        }
        return Ok(None);
    };
    if db.get(CATALOG_KEY).map_err(io)?.is_some() {
        return Err(corrupt("concrete import has a conflicting genesis catalog"));
    }
    let initial = decode_concrete_state_provenance(&bytes).map_err(corrupt)?;
    let anchor = concrete_identity(initial.committed_state);
    if anchor.period.is_genesis()
        || initial != initial_provenance(provenance.identity, anchor)
        || anchor.period.as_u64().checked_add(provenance.generation)
            != Some(provenance.committed_state.period)
        || (provenance.generation == 0 && provenance != &initial)
    {
        return Err(corrupt("inconsistent concrete import lineage"));
    }
    Ok(Some(anchor))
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
        writer.account([0; 20])?;
        writer.check_published_versions()?;
        let identity = FinalChainConcreteIdentity {
            policy_version: FINAL_CHAIN_CONCRETE_PROJECTION_VERSION,
            database_id: open::random_database_id()?,
            chain_id,
        };
        let bytes = encode_concrete_state_provenance(&initial_provenance(identity, committed));
        let mut batch = WriteBatch::default();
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
