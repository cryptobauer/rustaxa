//! Staging and reads of prepared or durable concrete state content.

use super::*;

impl ConcreteStateWriter {
    /// Persists CF1-CF5 content and version rows for `prepared`, without moving
    /// the descriptor or writing provenance/catalog/publication metadata. Old
    /// roots and old version rows remain readable. This is staging only; a
    /// successful return is not a committed or published state generation.
    pub fn persist_contents(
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
        self.verify_account_at(Some(prepared), address)?;
        match self.select_value_at(Some(prepared), "3", account_version_prefix(address))? {
            Some(value) if value.is_empty() => Ok(ConcreteRead::Tombstone),
            Some(value) => decode_physical_account(&value).map(ConcreteRead::Present),
            None => Ok(ConcreteRead::Absent),
        }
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

    pub(super) fn select_account_at(
        &self,
        prepared: Option<&PreparedConcreteState>,
        address: [u8; 20],
    ) -> Result<Option<ConcreteAccountRecord>, ConcreteReadError> {
        match self.select_value_at(prepared, "3", account_version_prefix(address))? {
            Some(value) if !value.is_empty() => decode_physical_account(&value).map(Some),
            _ => Ok(None),
        }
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

    pub(super) fn verify_prior_account(&self, address: [u8; 20]) -> Result<(), ConcreteReadError> {
        self.verify_account_at(None, address)
    }

    pub(super) fn verify_account_at(
        &self,
        prepared: Option<&PreparedConcreteState>,
        address: [u8; 20],
    ) -> Result<(), ConcreteReadError> {
        let path = account_version_prefix(address);
        let identity = prepared.map_or(self.prior, |prepared| prepared.next);
        let store = PreparedTrieStore {
            writer: self,
            prepared,
            identity,
            node_column: "2",
            value_column: "3",
            address: None,
        };
        let proof = verify_path(
            &store,
            identity.state_root,
            path,
            "2",
            "3",
            |path| path,
            TrieSchema::Account,
        )?;
        let selected = store.value_for_prefix(path)?;
        match (proof, selected) {
            (PathProof::Member(proved), Some(selected)) if proved == selected => Ok(()),
            (PathProof::Member(_), _) => Err(corrupt(
                "prior account trie member differs from its physical version",
            )),
            (PathProof::NonMember, Some(selected)) if !selected.is_empty() => Err(corrupt(
                "prior account non-membership conflicts with a live physical version",
            )),
            (PathProof::NonMember, _) => Ok(()),
        }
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
