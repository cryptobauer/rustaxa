//! Staging and reads of prepared or durable concrete state content.

use std::cell::RefCell;

use rocksdb::DBRawIteratorWithThreadMode;

use super::*;

impl ConcreteStateWriter {
    /// Persists CF1-CF5 content and version rows for `prepared`, without moving
    /// the descriptor or writing provenance/catalog/publication metadata. Old
    /// roots and old version rows remain readable. This is staging only; a
    /// successful return is not a committed or published state generation.
    #[cfg(test)]
    pub(super) fn persist_contents(
        &self,
        prepared: &PreparedConcreteState,
    ) -> Result<(), ConcreteReadError> {
        self.ensure_durable_prior()?;
        if prepared.writer_id != self.writer_id
            || prepared.prior != self.prior
            || prepared.sequence != self.sequence.get()
            || self.persisted_sequence.get().is_some()
        {
            return Err(corrupt(
                "prepared state is stale, foreign, or already persisted",
            ));
        }
        if current_identity(&self.db)? != self.durable_prior {
            return Err(corrupt("cannot stage rows after descriptor changed"));
        }
        let mut batch = WriteBatch::default();
        self.append_prepared_contents(prepared, &mut batch, false)?;
        self.db.write(batch).map_err(io)?;
        self.persisted_sequence.set(Some(prepared.sequence));
        Ok(())
    }

    /// Writes the next descriptor and compatible rows in one synchronous batch
    /// for a reference fixture. A database with lifecycle metadata must use
    /// approved lifecycle publication instead.
    #[cfg(feature = "synthetic-fixtures")]
    pub fn commit_reference_fixture(
        self,
        prepared: PreparedConcreteState,
    ) -> Result<(), ConcreteReadError> {
        if !super::super::lifecycle::is_unmanaged(&self.db)? {
            return Err(corrupt("a reference fixture cannot commit lifecycle state"));
        }
        self.check_published_versions()?;
        let mut batch = WriteBatch::default();
        self.append_prepared_contents(&prepared, &mut batch, false)?;
        super::super::latest_views::append(&self.db, &prepared, &mut batch, false)?;
        batch.put(DESCRIPTOR_KEY, encode_descriptor(prepared.next));
        let mut options = rocksdb::WriteOptions::default();
        options.set_sync(true);
        self.db.write_opt(batch, &options).map_err(io)
    }

    /// An upstream or interrupted fixture writer can leave an unrelated future
    /// version that becomes visible when Rustaxa advances the descriptor.
    pub(in crate::concrete_state) fn check_published_versions(
        &self,
    ) -> Result<(), ConcreteReadError> {
        let head = self.prior.period.as_u64().to_be_bytes();
        for column in ["3", "5"] {
            let cf = self
                .db
                .cf_handle(column)
                .ok_or_else(|| corrupt("missing version column"))?;
            let mut options = rocksdb::ReadOptions::default();
            options.fill_cache(false);
            let mut rows = self.db.raw_iterator_cf_opt(&cf, options);
            rows.seek_to_first();
            while let Some(key) = rows.key() {
                if key.len() != 40 {
                    return Err(corrupt("invalid concrete version key"));
                }
                if key[32..] > head[..] {
                    return Err(corrupt(
                        "concrete database contains unpublished version rows",
                    ));
                }
                rows.next();
            }
            rows.status().map_err(io)?;
        }
        Ok(())
    }

    pub(in crate::concrete_state) fn append_prepared_contents(
        &self,
        prepared: &PreparedConcreteState,
        batch: &mut WriteBatch,
        genesis: bool,
    ) -> Result<(), ConcreteReadError> {
        self.ensure_durable_prior()?;
        if prepared.writer_id != self.writer_id
            || prepared.prior != self.prior
            || prepared.sequence != self.sequence.get()
        {
            return Err(corrupt(
                "prepared state is stale or belongs to another writer",
            ));
        }
        if genesis {
            if self.db.get(DESCRIPTOR_KEY).map_err(io)?.is_some() {
                return Err(corrupt(
                    "fresh database acquired a descriptor before genesis commit",
                ));
            }
        } else if current_identity(&self.db)? != self.durable_prior {
            return Err(corrupt("cannot use prepared rows after descriptor changed"));
        }
        for (row, value) in &prepared.rows {
            let handle = self
                .db
                .cf_handle(row.column)
                .ok_or_else(|| corrupt("prepared row column disappeared"))?;
            if row.column == "1" || row.column == "2" || row.column == "4" {
                if let Some(existing) = self
                    .db
                    .get_cf(&handle, &row.key)
                    .map_err(|e| diagnostic_io(e, "prepared_row_get", row.column, "prepared_row"))?
                    && existing != *value
                {
                    return Err(corrupt(
                        "content-addressed row conflicts with existing bytes",
                    ));
                }
            } else if self
                .db
                .get_cf(&handle, &row.key)
                .map_err(|e| diagnostic_io(e, "prepared_row_get", row.column, "prepared_row"))?
                .is_some()
            {
                return Err(corrupt("prepared version row already exists"));
            }
            batch.put_cf(&handle, &row.key, value);
        }
        Ok(())
    }

    /// Reads one exact account row from `prepared`'s next-generation overlay,
    /// falling back to the authenticated prior generation when this preparation
    /// did not touch the address. The result is an in-memory execution view; it
    /// does not assert that the next identity was persisted or published.
    pub fn prepared_account(
        &self,
        prepared: &PreparedConcreteState,
        address: [u8; 20],
    ) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError> {
        self.validate_prepared(prepared)?;
        self.verified_account(Some(prepared), address)
    }

    /// Borrows an execution-only reader for an exact validated preparation.
    pub(in crate::concrete_state) fn prepared_view<'a>(
        &'a self,
        prepared: &'a PreparedConcreteState,
    ) -> Result<PreparedConcreteView<'a>, ConcreteReadError> {
        self.validate_prepared(prepared)?;
        Ok(PreparedConcreteView {
            writer: self,
            prepared,
        })
    }

    pub(in crate::concrete_state) fn prepared_token(
        &self,
        prepared: &PreparedConcreteState,
    ) -> Result<(u64, u64), ConcreteReadError> {
        self.validate_prepared(prepared)?;
        Ok((prepared.writer_id, prepared.sequence))
    }

    pub(super) fn prepared_storage(
        &self,
        prepared: &PreparedConcreteState,
        address: [u8; 20],
        key: ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        self.validate_prepared(prepared)?;
        match self.select_value_at(Some(prepared), "5", storage_version_prefix(address, key))? {
            Some(value) if value.is_empty() => Ok(ConcreteRead::Tombstone),
            Some(value) => Ok(ConcreteRead::Present(value)),
            None => Err(ConcreteReadError::HistoryUnavailable(prepared.next)),
        }
    }

    pub(super) fn prepared_code(
        &self,
        prepared: &PreparedConcreteState,
        code_hash: [u8; 32],
    ) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        self.validate_prepared(prepared)?;
        let Some(code) = self.code_at(Some(prepared), code_hash)? else {
            return Err(ConcreteReadError::HistoryUnavailable(prepared.next));
        };
        if keccak256(&code) != code_hash {
            return Err(corrupt("code bytes do not match their Keccak-256 key"));
        }
        Ok(ConcreteRead::Present(code))
    }

    /// Returns the database path this handle is pinned to.
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub(in crate::concrete_state) fn from_fresh_database(db: DB, path: PathBuf) -> Self {
        Self {
            db: Arc::new(db),
            path,
            prior: ConcreteStateIdentity {
                period: FinalChainBlockNumber::GENESIS,
                state_root: empty_trie_root(),
            },
            durable_prior: ConcreteStateIdentity {
                period: FinalChainBlockNumber::GENESIS,
                state_root: empty_trie_root(),
            },
            writer_id: NEXT_WRITER_ID.fetch_add(1, Ordering::Relaxed),
            sequence: Cell::new(0),
            persisted_sequence: Cell::new(None),
        }
    }

    pub(in crate::concrete_state) fn invalidate_preparations(
        &self,
    ) -> Result<(), ConcreteReadError> {
        let sequence = self
            .sequence
            .get()
            .checked_add(1)
            .ok_or_else(|| corrupt("concrete writer preparation sequence overflow"))?;
        self.sequence.set(sequence);
        Ok(())
    }

    pub(super) fn validate_prepared(
        &self,
        prepared: &PreparedConcreteState,
    ) -> Result<(), ConcreteReadError> {
        if prepared.writer_id != self.writer_id
            || prepared.prior != self.prior
            || prepared.sequence != self.sequence.get()
        {
            return Err(corrupt(
                "prepared state is stale or belongs to another writer",
            ));
        }
        if current_identity(&self.db)? != self.durable_prior {
            return Err(corrupt("prepared state prior is no longer the descriptor"));
        }
        Ok(())
    }

    pub(super) fn ensure_durable_prior(&self) -> Result<(), ConcreteReadError> {
        if self.prior != self.durable_prior {
            return Err(corrupt(
                "historical read-only preparation cannot persist compatible rows",
            ));
        }
        Ok(())
    }

    pub(super) fn verify_prepared_storage_path(
        &self,
        prepared: &PreparedConcreteState,
        address: [u8; 20],
        key: ConcreteStorageKey,
    ) -> Result<ConcreteStoragePath, ConcreteReadError> {
        let root = match self.prepared_account(prepared, address)? {
            ConcreteRead::Present(record) => record.account.storage_root,
            ConcreteRead::Absent | ConcreteRead::Tombstone => {
                return Ok(ConcreteStoragePath::NonMember);
            }
        };
        let Some(root) = root else {
            return Ok(ConcreteStoragePath::NonMember);
        };
        let store = PreparedTrieStore {
            phase_rows: None,
            writer: self,
            prepared: Some(prepared),
            identity: prepared.next,
            node_column: "4",
            value_column: "5",
            address: Some(address),
        };
        let path = storage_trie_path(key);
        match verify_path(
            &store,
            root,
            path,
            "4",
            "5",
            |path| storage_prefix_for_path(address, path),
            TrieSchema::Storage,
        )? {
            PathProof::NonMember => Ok(ConcreteStoragePath::NonMember),
            PathProof::Member(proved) => {
                let selected = store.value_for_prefix(storage_prefix_for_path(address, path))?;
                if selected.as_deref() != Some(proved.as_slice()) {
                    return Err(corrupt(
                        "prepared storage trie member differs from its physical version",
                    ));
                }
                Ok(ConcreteStoragePath::Member(proved))
            }
        }
    }

    pub(in crate::concrete_state) fn verify_prior_storage_path(
        &self,
        address: [u8; 20],
        key: ConcreteStorageKey,
    ) -> Result<ConcreteStoragePath, ConcreteReadError> {
        let root = match ConcreteStateRead::account(self, address)? {
            ConcreteRead::Present(record) => record.account.storage_root,
            ConcreteRead::Absent | ConcreteRead::Tombstone => {
                return Ok(ConcreteStoragePath::NonMember);
            }
        };
        let Some(root) = root else {
            return Ok(ConcreteStoragePath::NonMember);
        };
        let store = PreparedTrieStore {
            phase_rows: None,
            writer: self,
            prepared: None,
            identity: self.prior,
            node_column: "4",
            value_column: "5",
            address: Some(address),
        };
        let path = storage_trie_path(key);
        match verify_path(
            &store,
            root,
            path,
            "4",
            "5",
            |path| storage_prefix_for_path(address, path),
            TrieSchema::Storage,
        )? {
            PathProof::NonMember => Ok(ConcreteStoragePath::NonMember),
            PathProof::Member(proved) => {
                let selected = store.value_for_prefix(storage_prefix_for_path(address, path))?;
                if selected.as_deref() != Some(proved.as_slice()) {
                    return Err(corrupt(
                        "prior storage trie member differs from its physical version",
                    ));
                }
                Ok(ConcreteStoragePath::Member(proved))
            }
        }
    }

    pub(super) fn verified_account(
        &self,
        prepared: Option<&PreparedConcreteState>,
        address: [u8; 20],
    ) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError> {
        let identity = prepared.map_or(self.prior, |state| state.next);
        self.verify_account_rows(prepared, None, identity, address)
    }

    pub(super) fn verify_account_rows(
        &self,
        prepared: Option<&PreparedConcreteState>,
        phase_rows: Option<&BTreeMap<RowKey, Vec<u8>>>,
        identity: ConcreteStateIdentity,
        address: [u8; 20],
    ) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError> {
        let path = account_version_prefix(address);
        let store = PreparedTrieStore {
            phase_rows,
            writer: self,
            prepared,
            identity,
            node_column: "2",
            value_column: "3",
            address: None,
        };
        store.account(path)
    }

    pub(super) fn get(
        &self,
        column: &str,
        key: &[u8],
    ) -> Result<Option<Vec<u8>>, ConcreteReadError> {
        let handle = self
            .db
            .cf_handle(column)
            .ok_or_else(|| corrupt(format!("column family {column:?} is missing")))?;
        self.db
            .get_cf(&handle, key)
            .map_err(|e| diagnostic_io(e, "prior_prepared_get", column, "content"))
    }

    pub(super) fn select_value_at(
        &self,
        prepared: Option<&PreparedConcreteState>,
        column: &'static str,
        prefix: [u8; 32],
    ) -> Result<Option<Vec<u8>>, ConcreteReadError> {
        PreparedTrieStore {
            phase_rows: None,
            writer: self,
            prepared,
            identity: prepared.map_or(self.prior, |prepared| prepared.next),
            node_column: if column == "3" { "2" } else { "4" },
            value_column: column,
            address: None,
        }
        .value_for_prefix(prefix)
    }

    pub(super) fn code_at(
        &self,
        prepared: Option<&PreparedConcreteState>,
        code_hash: [u8; 32],
    ) -> Result<Option<Vec<u8>>, ConcreteReadError> {
        if let Some(prepared) = prepared {
            let row = RowKey {
                column: "1",
                key: code_hash.to_vec(),
            };
            if let Some(code) = prepared.rows.get(&row) {
                return Ok(Some(code.clone()));
            }
        }
        self.get("1", &code_hash)
    }

    pub(super) fn validate_code_reference_at(
        &self,
        record: &ConcreteAccountRecord,
        staged: &BTreeMap<[u8; 32], Vec<u8>>,
        prepared: Option<&PreparedConcreteState>,
    ) -> Result<(), ConcreteReadError> {
        if record.account.code_size == 0 {
            return Ok(());
        }
        let hash = record
            .account
            .code_hash
            .ok_or_else(|| corrupt("nonzero account code size has no code hash"))?;
        let code = match staged.get(&hash) {
            Some(code) => code.clone(),
            None => self
                .code_at(prepared, hash)?
                .ok_or_else(|| corrupt("account references unavailable code bytes"))?,
        };
        if code.len() as u64 != record.account.code_size || keccak256(&code) != hash {
            return Err(corrupt("account code hash or size differs from code bytes"));
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn publish_descriptor_for_reopen_test(
        &self,
        prepared: &PreparedConcreteState,
    ) -> Result<(), ConcreteReadError> {
        if self.persisted_sequence.get() != Some(prepared.sequence) {
            return Err(corrupt("test descriptor advance requires staged contents"));
        }
        self.db
            .put(DESCRIPTOR_KEY, encode_descriptor(prepared.next))
            .map_err(io)
    }
}

#[derive(Default)]
pub(crate) struct PriorAccountProofs {
    identity: Option<(u64, ConcreteStateIdentity)>,
    cache: AccountProofCache,
}

impl ConcreteStateWriter {
    pub(in crate::concrete_state) fn prior_account_with_proofs(
        &self,
        address: [u8; 20],
        proofs: &mut PriorAccountProofs,
    ) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError> {
        let identity = (self.writer_id, self.prior);
        if proofs.identity != Some(identity) {
            *proofs = PriorAccountProofs {
                identity: Some(identity),
                ..PriorAccountProofs::default()
            };
        }
        let store = PriorAccountStore {
            state: PreparedTrieStore {
                phase_rows: None,
                writer: self,
                prepared: None,
                identity: self.prior,
                node_column: "2",
                value_column: "3",
                address: None,
            },
            versions: RefCell::default(),
        };
        let path = account_version_prefix(address);
        let result = verify_account_path(&store, path, &proofs.cache)
            .and_then(|proof| account_from_proof(proof, || store.select_version(path)));
        if result.is_err() {
            *proofs = PriorAccountProofs::default();
        }
        result
    }
}

struct PriorAccountStore<'a> {
    state: PreparedTrieStore<'a>,
    versions: RefCell<Option<DBRawIteratorWithThreadMode<'a, DB>>>,
}

impl PriorAccountStore<'_> {
    fn select_version(&self, prefix: [u8; 32]) -> Result<Option<Vec<u8>>, ConcreteReadError> {
        let mut versions = self.versions.borrow_mut();
        let db = &self.state.writer.db;
        let cursor = match &mut *versions {
            Some(cursor) => cursor,
            slot => {
                let column = db
                    .cf_handle("3")
                    .ok_or_else(|| corrupt("value column family \"3\" is missing"))?;
                slot.insert(db.raw_iterator_cf(&column))
            }
        };
        cursor.seek_for_prev(versioned_key(prefix, self.state.identity.period));
        let Some((key, value)) = cursor.item() else {
            cursor.status().map_err(|error| {
                diagnostic_io(
                    error,
                    "history_seek_next_prior_prepared",
                    "3",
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
}

impl PhysicalTrieStore for PriorAccountStore<'_> {
    fn identity(&self) -> ConcreteStateIdentity {
        self.state.identity
    }

    fn node(&self, column: &str, hash: [u8; 32]) -> Result<Option<Vec<u8>>, ConcreteReadError> {
        PhysicalTrieStore::node(&self.state, column, hash)
    }

    fn value(
        &self,
        column: &str,
        prefix: [u8; 32],
        period: FinalChainBlockNumber,
    ) -> Result<Option<SelectedVersion>, ConcreteReadError> {
        if column != self.state.value_column || period != self.state.identity.period {
            return Err(corrupt("trie proof requested an unexpected value view"));
        }
        self.select_version(prefix)
            .map(|selected| selected.map(|value| SelectedVersion { value }))
    }
}

impl PreparedTrieStore<'_> {
    fn account(
        &self,
        path: [u8; 32],
    ) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError> {
        let proof = verify_path(
            self,
            self.identity.state_root,
            path,
            "2",
            "3",
            |path| path,
            TrieSchema::Account,
        )?;
        account_from_proof(proof, || self.value_for_prefix(path))
    }
}

fn account_from_proof(
    proof: PathProof,
    select_version: impl FnOnce() -> Result<Option<Vec<u8>>, ConcreteReadError>,
) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError> {
    match proof {
        PathProof::Member(value) => decode_physical_account(&value).map(ConcreteRead::Present),
        PathProof::NonMember => match select_version()? {
            Some(value) if value.is_empty() => Ok(ConcreteRead::Tombstone),
            Some(_) => Err(corrupt(
                "prior account non-membership conflicts with a live physical version",
            )),
            None => Ok(ConcreteRead::Absent),
        },
    }
}
