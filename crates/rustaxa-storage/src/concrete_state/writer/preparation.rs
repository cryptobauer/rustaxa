//! Validation and preparation of incremental trie and value changes.

use super::*;

impl ConcreteStateWriter {
    /// Derives incremental roots and compatible rows without mutating RocksDB.
    /// The requested period must immediately follow the pinned descriptor.
    pub fn prepare(
        &self,
        next_period: FinalChainBlockNumber,
        mutations: ConcreteStateMutationBatch,
    ) -> Result<PreparedConcreteState, ConcreteReadError> {
        self.prepare_inner(next_period, mutations, false)
    }

    pub(in crate::concrete_state) fn prepare_genesis(
        &self,
        mutations: ConcreteStateMutationBatch,
    ) -> Result<PreparedConcreteState, ConcreteReadError> {
        self.prepare_inner(FinalChainBlockNumber::GENESIS, mutations, true)
    }

    #[cfg(feature = "synthetic-fixtures")]
    pub(in crate::concrete_state) fn prepare_synthetic_initial_state(
        &self,
        period: FinalChainBlockNumber,
        mutations: ConcreteStateMutationBatch,
    ) -> Result<PreparedConcreteState, ConcreteReadError> {
        self.prepare_inner(period, mutations, true)
    }

    fn prepare_inner(
        &self,
        next_period: FinalChainBlockNumber,
        mutations: ConcreteStateMutationBatch,
        genesis: bool,
    ) -> Result<PreparedConcreteState, ConcreteReadError> {
        self.validate_preparation_base(next_period, None, genesis, None)?;
        let mut account_changes = BTreeMap::new();
        for mutation in mutations.accounts {
            if account_changes
                .insert(mutation.address(), mutation)
                .is_some()
            {
                return Err(corrupt("duplicate account mutation"));
            }
        }
        let mut storage_changes = OrderedStorageChanges::new();
        for mutation in mutations.storage {
            validate_storage_value(&mutation.value)?;
            let slots = storage_changes.entry(mutation.address).or_default();
            if slots.iter().any(|(key, _)| *key == mutation.key) {
                return Err(corrupt("duplicate storage mutation"));
            }
            slots.push((mutation.key, mutation.value));
        }
        let code_changes = normalize_code_insertions(mutations.code)?;
        self.prepare_from_base(
            next_period,
            None,
            account_changes,
            storage_changes,
            code_changes,
            None,
        )
    }

    /// Applies one ordered observer phase to the supplied base, or to the
    /// durable prior for the first phase. Rows remain unpublished and in memory.
    /// Repeated storage keys are processed in supplied order.
    pub(in crate::concrete_state) fn prepare_observer_phase(
        &self,
        next_period: FinalChainBlockNumber,
        base: Option<&mut PreparedConcreteState>,
        delta: ConcreteObserverPhaseDelta,
    ) -> Result<PreparedConcreteState, ConcreteReadError> {
        self.prepare_observer_phase_inner(next_period, base, delta, None, None)
    }

    pub(super) fn prepare_initial_overlay(
        &self,
        next_period: FinalChainBlockNumber,
        mut delta: ConcreteBlockOverlayDelta,
    ) -> Result<PreparedConcreteState, ConcreteReadError> {
        let phase = std::mem::take(&mut delta.phase);
        self.prepare_observer_phase_inner(next_period, None, phase, Some(delta), None)
    }

    pub(super) fn prepare_observer_phase_inner(
        &self,
        next_period: FinalChainBlockNumber,
        base: Option<&mut PreparedConcreteState>,
        delta: ConcreteObserverPhaseDelta,
        overlay: Option<ConcreteBlockOverlayDelta>,
        checked: Option<transition::CheckedPrior>,
    ) -> Result<PreparedConcreteState, ConcreteReadError> {
        self.validate_preparation_base(next_period, base.as_deref(), false, checked)?;
        let mut account_changes = BTreeMap::new();
        for mutation in delta.accounts {
            if account_changes
                .insert(mutation.address(), mutation)
                .is_some()
            {
                return Err(corrupt("duplicate account mutation"));
            }
        }
        let mut storage_changes = OrderedStorageChanges::new();
        for mutation in delta.storage {
            validate_storage_value(&mutation.value)?;
            storage_changes
                .entry(mutation.address)
                .or_default()
                .push((mutation.key, mutation.value));
        }
        let code_changes = normalize_code_insertions(delta.code)?;
        self.prepare_from_base(
            next_period,
            base,
            account_changes,
            storage_changes,
            code_changes,
            overlay,
        )
    }

    fn validate_preparation_base(
        &self,
        next_period: FinalChainBlockNumber,
        base: Option<&PreparedConcreteState>,
        genesis: bool,
        checked: Option<transition::CheckedPrior>,
    ) -> Result<(), ConcreteReadError> {
        if genesis {
            if base.is_some()
                || self.prior.period != FinalChainBlockNumber::GENESIS
                || self.prior.state_root != empty_trie_root()
                || self.db.get(DESCRIPTOR_KEY).map_err(io)?.is_some()
            {
                return Err(corrupt(
                    "genesis preparation requires a fresh descriptorless database",
                ));
            }
        } else {
            if checked.is_none() && current_identity(&self.db)? != self.durable_prior {
                return Err(corrupt("concrete descriptor changed after writer open"));
            }
            match base {
                Some(prepared) => {
                    // Direct preparation or the live owner has checked the descriptor.
                    self.validate_prepared_binding(prepared)?;
                    if prepared.next.period != next_period {
                        return Err(corrupt(
                            "observer phases must remain in one prepared period",
                        ));
                    }
                }
                None if self.prior.period.checked_next() != Some(next_period) => {
                    return Err(corrupt(
                        "prepared state period must immediately follow its prior",
                    ));
                }
                None => {}
            }
        }
        if self.persisted_sequence.get().is_some() {
            return Err(corrupt(
                "this writer already staged unpublished rows for its prior",
            ));
        }
        Ok(())
    }

    fn prepare_from_base(
        &self,
        next_period: FinalChainBlockNumber,
        mut base_state: Option<&mut PreparedConcreteState>,
        mut account_changes: BTreeMap<[u8; 20], ConcreteAccountMutation>,
        storage_changes: OrderedStorageChanges,
        code_changes: BTreeMap<[u8; 32], Vec<u8>>,
        overlay: Option<ConcreteBlockOverlayDelta>,
    ) -> Result<PreparedConcreteState, ConcreteReadError> {
        let base = base_state.as_deref();
        let sequence = self
            .sequence
            .get()
            .checked_add(1)
            .ok_or_else(|| corrupt("concrete writer preparation sequence overflow"))?;
        for address in storage_changes.keys() {
            if matches!(
                account_changes.get(address),
                Some(ConcreteAccountMutation::Delete { .. })
            ) {
                return Err(corrupt(
                    "account deletion cannot be combined with storage mutations",
                ));
            }
        }

        let storage_touched = storage_changes.keys().copied().collect::<BTreeSet<_>>();
        let touched_accounts = account_changes
            .keys()
            .copied()
            .chain(storage_changes.keys().copied())
            .collect::<BTreeSet<_>>();
        let durable = VersionProbe::for_accounts(touched_accounts.len());
        let base_identity = base.map_or(self.prior, |prepared| prepared.next);
        let mut prior_accounts = BTreeMap::new();
        for address in touched_accounts {
            if let ConcreteRead::Present(record) = self.account_rows(
                base,
                None,
                base_identity,
                address,
                self.phase_branches.as_ref(),
                Some(&durable),
            )? {
                prior_accounts.insert(address, record);
            }
        }

        let mut rows = BTreeMap::new();
        if let Some(overlay) = &overlay {
            for address in &overlay.reset_storage {
                if !account_changes.contains_key(address) {
                    return Err(corrupt("storage reset has no account mutation"));
                }
            }
            for slot in &overlay.retired_storage {
                if !overlay.reset_storage.contains(&slot.address) {
                    return Err(corrupt("retired storage has no account reset"));
                }
                validate_storage_value(&slot.value)?;
                self.verify_prior_storage_path(slot.address, slot.key)?;
                let key =
                    versioned_key(storage_version_prefix(slot.address, slot.key), next_period);
                merge_prepared_row(
                    base,
                    &mut rows,
                    "5",
                    key.to_vec(),
                    slot.value.clone().unwrap_or_default(),
                )?;
            }
        }
        let storage_was_reset = |address: &[u8; 20]| {
            overlay
                .as_ref()
                .is_some_and(|overlay| overlay.reset_storage.contains(address))
        };
        for (address, slots) in storage_changes {
            let prior_record = prior_accounts.remove(&address);
            let prior_storage_root = if storage_was_reset(&address) {
                empty_trie_root()
            } else {
                prior_record
                    .as_ref()
                    .and_then(|record| record.account.storage_root)
                    .unwrap_or_else(empty_trie_root)
            };
            let change = account_changes.remove(&address);
            let explicit = change.is_some();
            let base_record = match change {
                Some(ConcreteAccountMutation::Upsert { record, .. }) => {
                    validate_record(&record)?;
                    Some(record)
                }
                Some(ConcreteAccountMutation::Delete { .. }) => unreachable!("rejected above"),
                None => prior_record,
            };
            let store = PreparedTrieStore {
                durable_accounts: None,
                phase_rows: None,
                writer: self,
                prepared: base,
                identity: base_identity,
                node_column: "4",
                value_column: "5",
                address: Some(address),
            };
            let unique_keys = slots.iter().map(|(key, _)| *key).collect::<BTreeSet<_>>();
            for key in unique_keys {
                let path = storage_trie_path(key);
                let proof = verify_path(
                    &store,
                    prior_storage_root,
                    path,
                    "4",
                    "5",
                    |path| storage_prefix_for_path(address, path),
                    TrieSchema::Storage,
                )?;
                if let PathProof::Member(proved) = proof {
                    let selected =
                        store.value_for_prefix(storage_prefix_for_path(address, path))?;
                    if selected.as_deref() != Some(proved.as_slice()) {
                        return Err(corrupt(
                            "prepared storage trie member differs from its physical version",
                        ));
                    }
                }
            }

            let mut any_changed = false;
            let mut trie =
                IncrementalTrie::new(&store, "4", TrieSchema::Storage, prior_storage_root);
            for (key, value) in slots {
                let path = storage_trie_path(key);
                let changed = match &value {
                    Some(value) => {
                        trie.put(path, value.clone())?;
                        true
                    }
                    None => trie.delete(path)?,
                };
                if changed {
                    any_changed = true;
                    merge_prepared_row(
                        base,
                        &mut rows,
                        "5",
                        versioned_key(storage_version_prefix(address, key), next_period).to_vec(),
                        value.unwrap_or_default(),
                    )?;
                }
            }
            let commit = trie.commit()?;
            for (hash, node) in commit.nodes {
                merge_prepared_row(base, &mut rows, "4", hash.to_vec(), node)?;
            }
            if explicit || any_changed {
                let root = (commit.root != empty_trie_root()).then_some(commit.root);
                let mut record = base_record.ok_or_else(|| {
                    corrupt("live storage insertion has no prior or upserted account")
                })?;
                replace_storage_root(&mut record, root)?;
                account_changes
                    .insert(address, ConcreteAccountMutation::Upsert { address, record });
            }
        }

        for (address, mutation) in &mut account_changes {
            if storage_touched.contains(address) {
                continue;
            }
            if let ConcreteAccountMutation::Upsert { record, .. } = mutation {
                let prior_root = if storage_was_reset(address) {
                    None
                } else {
                    prior_accounts
                        .remove(address)
                        .and_then(|prior| prior.account.storage_root)
                };
                replace_storage_root(record, prior_root)?;
            }
        }

        let main_store = PreparedTrieStore {
            durable_accounts: Some(&durable),
            phase_rows: None,
            writer: self,
            prepared: base,
            identity: base_identity,
            node_column: "2",
            value_column: "3",
            address: None,
        };
        let mut main = IncrementalTrie::new(
            &main_store,
            "2",
            TrieSchema::Account,
            base_identity.state_root,
        );
        let mut changed_account_addresses = Vec::new();
        for (address, mutation) in account_changes {
            let path = self.phase_branches.as_ref().map_or_else(
                || account_version_prefix(address),
                |cache| cache.account_path(address),
            );
            let value = match mutation {
                ConcreteAccountMutation::Upsert { record, .. } => {
                    // Both update paths validated the preserved fields during root replacement.
                    self.validate_code_reference_at(&record, &code_changes, base)?;
                    main.put(path, record.physical_rlp.clone())?;
                    Some(record.physical_rlp)
                }
                ConcreteAccountMutation::Delete { .. } => {
                    let removed = main.delete(path)?;
                    (removed || overlay.is_some()).then(Vec::new)
                }
            };
            if let Some(value) = value {
                changed_account_addresses.push(address);
                merge_prepared_row(
                    base,
                    &mut rows,
                    "3",
                    versioned_key(path, next_period).to_vec(),
                    value,
                )?;
            }
        }
        let main_commit = main.commit()?;
        for (hash, node) in main_commit.nodes {
            merge_prepared_row(base, &mut rows, "2", hash.to_vec(), node)?;
        }
        for (code_hash, code) in code_changes {
            if let Some(existing) = self.code_at(base, code_hash)?
                && existing != code
            {
                return Err(corrupt("immutable code key already has different bytes"));
            }
            merge_prepared_row(base, &mut rows, "1", code_hash.to_vec(), code)?;
        }

        let next = ConcreteStateIdentity {
            period: next_period,
            state_root: main_commit.root,
        };
        // These proofs and the following execution reads select the same new root.
        let branches = self.phase_branches.as_ref();
        if let Some(cache) = branches {
            cache.clear();
        }
        let mut changed_accounts = Vec::with_capacity(changed_account_addresses.len());
        for address in changed_account_addresses {
            let account =
                self.account_rows(base, Some(&rows), next, address, branches, Some(&durable))?;
            changed_accounts.push((address, account));
        }

        // Keep the prior phase intact until every new row and proof passes validation.
        let mut storage_owners = storage_touched;
        if let Some(overlay) = overlay {
            storage_owners.extend(overlay.retired_storage.into_iter().map(|slot| slot.address));
        }
        // Choose one representation for the whole transition. The first
        // phase may precede a late request for proof reuse.
        let mut accounts = match base_state.as_deref_mut() {
            Some(base) => base.accounts.take(),
            None => branches.map(|_| transition::AccountRows::default()),
        };
        if let Some(index) = &mut accounts {
            for (key, value) in rows.extract_if(.., |key, _| matches!(key.column, "2" | "3")) {
                let table = if key.column == "2" {
                    &mut index.nodes
                } else {
                    &mut index.versions
                };
                table.insert(key.key.into_owned(), value);
            }
        }
        if let Some(base) = base_state {
            base.rows.extend(rows);
            rows = std::mem::take(&mut base.rows);
            base.storage_owners.extend(storage_owners);
            storage_owners = std::mem::take(&mut base.storage_owners);
        }
        let prepared = PreparedConcreteState {
            accounts,
            prior: self.prior,
            next,
            writer_id: self.writer_id,
            sequence,
            changed_accounts,
            storage_owners,
            rows,
        };
        self.sequence.set(sequence);
        Ok(prepared)
    }
}
