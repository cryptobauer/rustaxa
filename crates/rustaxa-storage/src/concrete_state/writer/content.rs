//! Staging and reads of prepared or durable concrete state content.

use super::*;

mod account_proof;
mod storage_proof;
pub(crate) use account_proof::PriorAccountProofs;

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

    /// Verifies the account against the unpublished root and selected version.
    pub fn prepared_account(
        &self,
        prepared: &PreparedConcreteState,
        address: [u8; 20],
    ) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError> {
        self.validate_prepared(prepared)?;
        let account = match self
            .transition_versions
            .as_ref()
            .and_then(|versions| versions.changed(self, prepared, address))
        {
            Some(account) => account,
            None => self.verified_account(Some(prepared), address)?,
        };
        if let Some(versions) = &self.transition_versions {
            versions.remember_verified(self, prepared, address, &account);
        }
        Ok(account)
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
            phase_branches: None,
            transition_versions: None,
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
        self.validate_prepared_binding(prepared)?;
        if version_probe::observed_identity(&self.db, self.transition_versions.as_deref())?
            != self.durable_prior
        {
            return Err(corrupt("prepared state prior is no longer the descriptor"));
        }
        Ok(())
    }

    pub(super) fn validate_prepared_binding(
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

    pub(super) fn verified_account(
        &self,
        prepared: Option<&PreparedConcreteState>,
        address: [u8; 20],
    ) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError> {
        self.verified_account_with_branches(prepared, address, self.phase_branches.as_ref())
    }

    pub(super) fn verified_account_with_branches(
        &self,
        prepared: Option<&PreparedConcreteState>,
        address: [u8; 20],
        branches: Option<&ProjectionBranches>,
    ) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError> {
        let identity = prepared.map_or(self.prior, |state| state.next);
        self.account_rows(prepared, None, identity, address, branches, None)
    }

    pub(super) fn account_rows(
        &self,
        prepared: Option<&PreparedConcreteState>,
        phase_rows: Option<&BTreeMap<RowKey, Vec<u8>>>,
        identity: ConcreteStateIdentity,
        address: [u8; 20],
        branches: Option<&ProjectionBranches>,
        durable_accounts: Option<&VersionProbe>,
    ) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError> {
        // Only the prior read of a write batch can consume a proof from execution.
        // The staged rows must be proved separately even if the root is unchanged.
        if phase_rows.is_none()
            && durable_accounts.is_some()
            && let (Some(versions), Some(base)) = (&self.transition_versions, prepared)
            && identity == base.next_identity()
            && let Some(account) = versions.take_verified(self, base, address)
        {
            return Ok(account);
        }
        let path = branches.map_or_else(
            || account_version_prefix(address),
            |cache| cache.account_path(address),
        );
        let store = PreparedTrieStore {
            durable_accounts,
            phase_rows,
            writer: self,
            prepared,
            identity,
            node_column: "2",
            value_column: "3",
            address: None,
        };
        store.account(path, branches)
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
            durable_accounts: None,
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
            let row = LookupKey {
                column: "1",
                key: code_hash.as_slice().into(),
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

impl PreparedTrieStore<'_> {
    pub(super) fn version_bytes<'a>(
        &'a self,
        key: &'a [u8; 40],
    ) -> Result<Option<std::borrow::Cow<'a, [u8]>>, ConcreteReadError> {
        if (self.phase_rows.is_some() || self.prepared.is_some())
            && let Some(value) = self.prepared_row(self.value_column, key)
        {
            return Ok(Some(std::borrow::Cow::Borrowed(value)));
        }
        let prefix = key[..32].try_into().expect("32-byte prefix");
        // The caller fixes the writer and prior period for one preparation.
        // Always select unpublished rows first, even when the prior is cached.
        if let Some(value) = self.durable_accounts.and_then(|rows| rows.get(&prefix)) {
            return Ok(Some(std::borrow::Cow::Owned(value)));
        }
        let prior = self
            .writer
            .transition_versions
            .as_ref()
            .filter(|_| self.value_column == "3")
            .and_then(|reader| reader.accounts(self.writer));
        if let Some(value) = prior.and_then(|rows| rows.get(&prefix)) {
            return Ok(Some(std::borrow::Cow::Owned(value)));
        }
        let selected = select_version(
            &self.writer.db,
            self.value_column,
            prefix,
            self.writer.prior.period,
        )?;
        if let (Some(rows), Some(value)) = (self.durable_accounts, &selected) {
            rows.remember(prefix, value);
        }
        if let (Some(rows), Some(value)) = (prior, &selected) {
            rows.remember(prefix, value);
        }
        Ok(selected.map(std::borrow::Cow::Owned))
    }

    fn account(
        &self,
        path: [u8; 32],
        branches: Option<&ProjectionBranches>,
    ) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError> {
        let proof = match branches {
            Some(branches) => branches.verify(self, path),
            None => verify_path(
                self,
                self.identity.state_root,
                path,
                "2",
                "3",
                |path| path,
                TrieSchema::Account,
            ),
        }?;
        account_from_proof(proof, || self.value_for_prefix(path))
    }
}

fn account_from_proof(
    proof: PathProof,
    select_version: impl FnOnce() -> Result<Option<Vec<u8>>, ConcreteReadError>,
) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError> {
    match proof {
        PathProof::Member(value) => {
            super::super::codec::decode_owned_account(value).map(ConcreteRead::Present)
        }
        PathProof::NonMember => match select_version()? {
            Some(value) if value.is_empty() => Ok(ConcreteRead::Tombstone),
            Some(_) => Err(corrupt(
                "prior account non-membership conflicts with a live physical version",
            )),
            None => Ok(ConcreteRead::Absent),
        },
    }
}
