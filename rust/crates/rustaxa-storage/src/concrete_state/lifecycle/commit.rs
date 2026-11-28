//! Atomic publication of approved state and metadata.

use super::*;

impl ConcreteStateLifecycle {
    /// Atomically commits prepared CF1-CF5 rows with descriptor, exact approved
    /// provenance, monotonic catalog, and pending-marker deletion. This consumes
    /// the handle; callers reopen and let FinalChain publish application state
    /// only after independently validating the returned exact facts.
    pub fn commit_approved(
        self,
        prepared: PreparedConcreteState,
        approval: ConcreteCommitApproval,
    ) -> Result<ConcreteLifecycleObservation, ConcreteReadError> {
        if self.observer_prepared.is_some() {
            return Err(corrupt(
                "ordered observer state requires its sealed phase output",
            ));
        }
        self.commit_prepared(prepared, approval)
    }

    /// Atomically commits the latest ordered observer overlay through the same
    /// marker, provenance, catalog, descriptor and synchronous write batch as
    /// cumulative preparation. The sealed output must identify the latest phase;
    /// an earlier or foreign output is rejected even when its root is equal.
    pub fn commit_observer_approved(
        mut self,
        output: ConcreteObserverPhaseOutput,
        approval: ConcreteCommitApproval,
    ) -> Result<ConcreteLifecycleObservation, ConcreteReadError> {
        self.ensure_usable()?;
        let prepared = self
            .observer_prepared
            .take()
            .ok_or_else(|| corrupt("no ordered observer phase is prepared"))?;
        let (writer_id, sequence) = self.writer.prepared_token(&prepared)?;
        if output.writer_id != writer_id
            || output.sequence != sequence
            || output.identity != prepared.next_identity()
        {
            return Err(corrupt("ordered observer phase output is stale or foreign"));
        }
        self.commit_prepared(prepared, approval)
    }

    /// Publish only authenticated final account and touched-storage trie nodes from the overlay.
    /// The caller supplies finite ceilings; failure occurs before database writes.
    pub fn commit_observer_final_trie_nodes(
        mut self,
        output: ConcreteObserverPhaseOutput,
        approval: ConcreteCommitApproval,
        limits: super::super::reader::ConcreteStorageInventoryLimits,
    ) -> Result<ConcreteLifecycleObservation, super::super::reader::ConcreteStorageInventoryError>
    {
        use super::super::reader::ConcreteStorageInventoryError as Error;
        self.ensure_usable().map_err(Error::Read)?;
        let mut prepared = self
            .observer_prepared
            .take()
            .ok_or_else(|| Error::Read(corrupt("no ordered observer phase is prepared")))?;
        let (writer_id, sequence) = self.writer.prepared_token(&prepared).map_err(Error::Read)?;
        if output.writer_id != writer_id
            || output.sequence != sequence
            || output.identity != prepared.next_identity()
        {
            return Err(Error::Read(corrupt(
                "ordered observer phase output is stale or foreign",
            )));
        }
        self.writer.retain_final_trie_nodes(&mut prepared, limits)?;
        self.commit_prepared(prepared, approval)
            .map_err(Error::Read)
    }

    /// Commits one ordered observer state and returns its successful batch receipt.
    #[cfg(feature = "synthetic-fixtures")]
    pub fn commit_observer_approved_with_receipt(
        mut self,
        output: ConcreteObserverPhaseOutput,
        approval: ConcreteCommitApproval,
    ) -> Result<(ConcreteLifecycleObservation, ConcreteCommittedReceipt), ConcreteReadError> {
        self.ensure_usable()?;
        let prepared = self
            .observer_prepared
            .take()
            .ok_or_else(|| corrupt("no ordered observer phase is prepared"))?;
        let (writer_id, sequence) = self.writer.prepared_token(&prepared)?;
        if output.writer_id != writer_id
            || output.sequence != sequence
            || output.identity != prepared.next_identity()
        {
            return Err(corrupt("ordered observer phase output is stale or foreign"));
        }
        let mut receipt = None;
        let observation = self.commit_prepared_inner(
            prepared,
            approval,
            |identity, prior, next, generation, intermediate, rows| {
                receipt = Some(concrete_committed_receipt(
                    identity,
                    prior,
                    next,
                    generation,
                    intermediate,
                    rows,
                ));
            },
        )?;
        Ok((
            observation,
            receipt.expect("commit callback follows successful write"),
        ))
    }

    /// Commits final trie nodes and returns the successful physical batch receipt.
    #[cfg(feature = "synthetic-fixtures")]
    pub fn commit_observer_final_trie_nodes_with_receipt(
        mut self,
        output: ConcreteObserverPhaseOutput,
        approval: ConcreteCommitApproval,
        limits: super::super::reader::ConcreteStorageInventoryLimits,
    ) -> Result<
        (ConcreteLifecycleObservation, ConcreteCommittedReceipt),
        super::super::reader::ConcreteStorageInventoryError,
    > {
        use super::super::reader::ConcreteStorageInventoryError as Error;
        self.ensure_usable().map_err(Error::Read)?;
        let mut prepared = self
            .observer_prepared
            .take()
            .ok_or_else(|| Error::Read(corrupt("no ordered observer phase is prepared")))?;
        let (writer_id, sequence) = self.writer.prepared_token(&prepared).map_err(Error::Read)?;
        if output.writer_id != writer_id
            || output.sequence != sequence
            || output.identity != prepared.next_identity()
        {
            return Err(Error::Read(corrupt(
                "ordered observer phase output is stale or foreign",
            )));
        }
        self.writer.retain_final_trie_nodes(&mut prepared, limits)?;
        let mut receipt = None;
        let observation = self
            .commit_prepared_inner(
                prepared,
                approval,
                |identity, prior, next, generation, intermediate, rows| {
                    receipt = Some(concrete_committed_receipt(
                        identity,
                        prior,
                        next,
                        generation,
                        intermediate,
                        rows,
                    ));
                },
            )
            .map_err(Error::Read)?;
        Ok((
            observation,
            receipt.expect("commit callback follows successful write"),
        ))
    }

    fn commit_prepared(
        mut self,
        prepared: PreparedConcreteState,
        approval: ConcreteCommitApproval,
    ) -> Result<ConcreteLifecycleObservation, ConcreteReadError> {
        self.commit_prepared_inner(prepared, approval, |_, _, _, _, _, _| {})
    }

    pub(super) fn commit_prepared_inner<F>(
        &mut self,
        prepared: PreparedConcreteState,
        approval: ConcreteCommitApproval,
        on_commit: F,
    ) -> Result<ConcreteLifecycleObservation, ConcreteReadError>
    where
        F: FnOnce(
            FinalChainConcreteIdentity,
            ConcreteStateIdentity,
            ConcreteStateIdentity,
            u64,
            &BTreeMap<RowKey, Vec<u8>>,
            &BTreeMap<RowKey, Vec<u8>>,
        ),
    {
        self.ensure_usable()?;
        let marker = self
            .pending
            .as_ref()
            .ok_or_else(|| corrupt("concrete execution marker is not staged"))?;
        if approval.marker_rlp != self.pending_rlp {
            return Err(corrupt(
                "approved concrete marker differs from staged bytes",
            ));
        }
        let approved_marker =
            decode_concrete_execution_marker(&approval.marker_rlp).map_err(corrupt)?;
        if &approved_marker != marker {
            return Err(corrupt(
                "approved concrete marker fields differ from staged marker",
            ));
        }
        if prepared.next_identity().period.as_u64() != marker.period {
            return Err(corrupt(
                "prepared concrete period differs from staged marker",
            ));
        }
        let provenance =
            decode_concrete_state_provenance(&approval.provenance_rlp).map_err(corrupt)?;
        let catalog = decode_concrete_storage_catalog(&approval.catalog_rlp).map_err(corrupt)?;
        let catalog_hash = concrete_storage_slot_catalog_hash(catalog.iter().copied());
        if catalog_hash != approval.catalog_hash
            || provenance.catalog_hash != approval.catalog_hash
            || provenance.projection_hash != approval.projection_hash
        {
            return Err(corrupt("approved projection or catalog hash mismatch"));
        }
        if !self
            .catalog
            .iter()
            .all(|prior| catalog.binary_search(prior).is_ok())
        {
            return Err(corrupt("concrete storage catalog is not monotonic"));
        }
        let expected = FinalChainConcreteStateProvenance {
            identity: marker.identity,
            generation: marker.generation,
            plan_hash: marker.plan_hash,
            committed_state: lifecycle_state(prepared.next_identity()),
            transactions_hash: marker.transactions_hash,
            rewards_hash: marker.rewards_hash,
            projection_hash: approval.projection_hash,
            catalog_hash: approval.catalog_hash,
        };
        if provenance != expected {
            return Err(corrupt(
                "approved provenance does not match prepared concrete state",
            ));
        }

        let mut batch = WriteBatch::default();
        for (row, value) in &self.intermediate_content {
            let handle = self
                .writer
                .db
                .cf_handle(row.column)
                .ok_or_else(|| corrupt("intermediate content column disappeared"))?;
            if let Some(existing) = self.writer.db.get_cf(&handle, &row.key).map_err(|e| {
                diagnostic_io(e, "prior_prepared_get", row.column, "intermediate_content")
            })? && existing != *value
            {
                return Err(corrupt(
                    "intermediate content row conflicts with durable bytes",
                ));
            }
            batch.put_cf(&handle, &row.key, value);
        }
        self.writer
            .append_prepared_contents(&prepared, &mut batch, false)?;
        batch.put(DESCRIPTOR_KEY, encode_descriptor(prepared.next_identity()));
        batch.put(PROVENANCE_KEY, &approval.provenance_rlp);
        batch.put(CATALOG_KEY, &approval.catalog_rlp);
        batch.delete(PENDING_KEY);
        write_sync(&self.writer.db, batch).map_err(|e| {
            #[cfg(feature = "synthetic-fixtures")]
            if std::env::var_os("RUST_LIB_BACKTRACE").as_deref() == Some(std::ffi::OsStr::new("1")) {
                eprintln!("sst_diagnostic operation=commit_write column=multiple key=commit_batch error={e:?}");
            }
            e
        })?;
        on_commit(
            provenance.identity,
            concrete_identity(self.provenance.committed_state),
            prepared.next_identity(),
            provenance.generation,
            &self.intermediate_content,
            &prepared.rows,
        );
        let committed = prepared.next_identity();
        self.writer.install_committed_identity(committed);
        let observation = ConcreteLifecycleObservation {
            identity: provenance.identity,
            committed,
            generation: provenance.generation,
            provenance_rlp: approval.provenance_rlp.clone(),
            catalog_rlp: approval.catalog_rlp.clone(),
            pending_marker_rlp: Vec::new(),
        };
        self.provenance = provenance;
        self.provenance_rlp = approval.provenance_rlp;
        self.catalog = catalog;
        self.catalog_rlp = approval.catalog_rlp;
        self.pending = None;
        self.pending_rlp.clear();
        self.intermediate_content.clear();
        self.observer_prepared = None;
        self.legacy_prepared = false;
        Ok(observation)
    }
}
