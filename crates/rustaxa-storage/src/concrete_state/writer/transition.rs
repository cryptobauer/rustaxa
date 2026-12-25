//! Isolated preparation and sealed import into the original state writer.

use super::*;

// Only a live source check on this transition can issue this proof.
// Consume it in the same call, before any mutation.
pub(super) struct CheckedPrior(());

pub(in crate::concrete_state) struct ConcreteTransitionWriter {
    writer: ConcreteStateWriter,
    prepared: Option<PreparedConcreteState>,
    source_token: (u64, u64),
    next_period: FinalChainBlockNumber,
}

pub(in crate::concrete_state) struct SealedConcreteTransition {
    source_token: (u64, u64),
    prior: ConcreteStateIdentity,
    next: ConcreteStateIdentity,
    changed_accounts: Vec<([u8; 20], ConcreteRead<ConcreteAccountRecord>)>,
    storage_owners: BTreeSet<[u8; 20]>,
    rows: BTreeMap<RowKey, Vec<u8>>,
}

impl SealedConcreteTransition {
    pub(in crate::concrete_state) fn account_update(
        &self,
        address: [u8; 20],
    ) -> Result<Option<ConcreteRead<ConcreteAccountRecord>>, ConcreteReadError> {
        let bytes = versioned_key(account_version_prefix(address), self.next.period);
        let key = LookupKey {
            column: "3",
            key: bytes.as_slice().into(),
        };
        match self.rows.get(&key) {
            None => Ok(None),
            Some(row) if row.is_empty() => Ok(Some(ConcreteRead::Tombstone)),
            Some(row) => decode_physical_account(row)
                .map(ConcreteRead::Present)
                .map(Some),
        }
    }

    pub(in crate::concrete_state) fn next_identity(&self) -> ConcreteStateIdentity {
        self.next
    }
}

// Only an isolated transition can move these rows out of the ordered map.
// Seal returns both columns to that map before import.
#[derive(Debug, Default)]
pub(super) struct AccountRows {
    pub(super) nodes: std::collections::HashMap<Vec<u8>, Vec<u8>>,
    pub(super) versions: std::collections::HashMap<Vec<u8>, Vec<u8>>,
}

impl PreparedConcreteState {
    pub(super) fn lookup<'a>(&'a self, key: &LookupKey<'a>) -> Option<&'a Vec<u8>> {
        if let Some(index) = &self.accounts {
            match key.column {
                "2" => return index.nodes.get(key.key.as_ref()),
                "3" => return index.versions.get(key.key.as_ref()),
                _ => {}
            }
        }
        self.rows.get(key)
    }
}

impl ConcreteTransitionWriter {
    #[cfg(test)]
    pub(super) fn phase_branch_hits(&self) -> u64 {
        self.writer.phase_branches.as_ref().unwrap().hits()
    }

    #[cfg(test)]
    pub(in crate::concrete_state) fn changed_account_hits(&self) -> usize {
        self.writer
            .transition_versions
            .as_ref()
            .unwrap()
            .post_hits
            .get()
    }

    #[cfg(test)]
    pub(in crate::concrete_state) fn verified_account_hits(&self) -> usize {
        self.writer.transition_versions.as_ref().unwrap().hits.get()
    }

    #[cfg(any(test, feature = "production_integration_test"))]
    pub(in crate::concrete_state) fn remove_prepared_account_version_for_test(
        &mut self,
        address: [u8; 20],
    ) -> Vec<u8> {
        if let Some(versions) = &mut self.writer.transition_versions {
            versions.clear_verified();
        }
        let key = RowKey {
            column: "3",
            key: versioned_key(account_version_prefix(address), self.next_period)
                .to_vec()
                .into(),
        };
        let prepared = self.prepared.as_mut().unwrap();
        if let Some(index) = &mut prepared.accounts {
            return index.versions.remove(key.key.as_ref()).unwrap();
        }
        prepared.rows.remove(&key).unwrap()
    }

    #[cfg(feature = "production_integration_test")]
    pub(in crate::concrete_state) fn replace_prepared_account_version_for_test(
        &mut self,
        address: [u8; 20],
        replace: impl FnOnce(&[u8]) -> Vec<u8>,
    ) -> Vec<u8> {
        if let Some(versions) = &mut self.writer.transition_versions {
            versions.clear_verified();
        }
        let key = RowKey {
            column: "3",
            key: versioned_key(account_version_prefix(address), self.next_period)
                .to_vec()
                .into(),
        };
        let prepared = self.prepared.as_mut().unwrap();
        let row = match &mut prepared.accounts {
            Some(index) => index.versions.get_mut(key.key.as_ref()),
            None => prepared.rows.get_mut(&key),
        }
        .unwrap();
        let original = row.clone();
        *row = replace(&original);
        original
    }

    pub(in crate::concrete_state) fn enable_prior_account_reuse(&mut self) {
        self.writer.transition_versions = Some(Box::new(version_probe::TransitionVersions::new(
            &self.writer,
        )));
    }

    pub(in crate::concrete_state) fn enable_phase_proof_reuse(&mut self) {
        self.writer.phase_branches = Some(ProjectionBranches::default());
    }

    pub(in crate::concrete_state) fn verify_source(
        &self,
        owner: &ConcreteStateWriter,
    ) -> Result<(), ConcreteReadError> {
        if owner.source_token_with_prior(self.writer.transition_versions.as_deref())?
            != self.source_token
        {
            return Err(corrupt("concrete transition source changed"));
        }
        Ok(())
    }

    pub(in crate::concrete_state) fn current_view(
        &self,
        owner: &ConcreteStateWriter,
        imported: bool,
    ) -> Result<ConcreteExecutionProbeView<'_>, ConcreteReadError> {
        self.check_prior(owner)?;
        self.writer.ensure_durable_prior()?;
        if let Some(prepared) = self.prepared.as_ref() {
            self.writer.validate_prepared_binding(prepared)?;
        } else if self.writer.persisted_sequence.get().is_some() {
            return Err(corrupt(
                "concrete transition source is not clean and committed",
            ));
        }
        Ok(ConcreteExecutionProbeView {
            imported,
            writer: &self.writer,
            prepared: self.prepared.as_ref(),
        })
    }

    fn check_prior(&self, owner: &ConcreteStateWriter) -> Result<CheckedPrior, ConcreteReadError> {
        self.verify_source(owner)?;
        // The source token already checked the descriptor for this database
        // and prior. The isolated writer still has its own preparation sequence.
        if !Arc::ptr_eq(&owner.db, &self.writer.db)
            || self.writer.durable_prior != owner.durable_prior
        {
            return Err(corrupt("concrete transition writer source changed"));
        }
        Ok(CheckedPrior(()))
    }

    pub(in crate::concrete_state) fn apply_phase(
        &mut self,
        owner: &ConcreteStateWriter,
        delta: ConcreteObserverPhaseDelta,
    ) -> Result<&PreparedConcreteState, ConcreteReadError> {
        let checked = self.check_prior(owner)?;
        let prepared = self.writer.prepare_observer_phase_inner(
            self.next_period,
            self.prepared.as_mut(),
            delta,
            None,
            Some(checked),
        );
        let prepared = prepared?;
        if let Some(versions) = &mut self.writer.transition_versions {
            versions.record_phase(&prepared);
        }
        self.prepared = Some(prepared);
        self.latest()
    }

    pub(in crate::concrete_state) fn apply_initial_overlay(
        &mut self,
        delta: ConcreteBlockOverlayDelta,
    ) -> Result<ConcreteStateIdentity, ConcreteReadError> {
        if self.prepared.is_some() {
            return Err(corrupt(
                "block overlay requires the first concrete checkpoint",
            ));
        }
        let prepared = self
            .writer
            .prepare_initial_overlay(self.next_period, delta)?;
        let checkpoint = prepared.next_identity();
        self.prepared = Some(prepared);
        Ok(checkpoint)
    }

    pub(in crate::concrete_state) fn latest(
        &self,
    ) -> Result<&PreparedConcreteState, ConcreteReadError> {
        let prepared = self
            .prepared
            .as_ref()
            .ok_or_else(|| corrupt("concrete transition has no successful phase"))?;
        self.writer.validate_prepared(prepared)?;
        Ok(prepared)
    }

    pub(in crate::concrete_state) fn seal(
        self,
    ) -> Result<SealedConcreteTransition, ConcreteReadError> {
        self.latest()?;
        let mut prepared = self
            .prepared
            .ok_or_else(|| corrupt("concrete transition has no successful phase"))?;
        if let Some(index) = prepared.accounts {
            for (column, table) in [("2", index.nodes), ("3", index.versions)] {
                for (key, value) in table {
                    prepared.rows.insert(
                        RowKey {
                            column,
                            key: key.into(),
                        },
                        value,
                    );
                }
            }
        }
        Ok(SealedConcreteTransition {
            source_token: self.source_token,
            prior: prepared.prior,
            next: prepared.next,
            changed_accounts: prepared.changed_accounts,
            storage_owners: prepared.storage_owners,
            rows: prepared.rows,
        })
    }
}

impl ConcreteStateWriter {
    pub(in crate::concrete_state) fn transition_source_token(
        &self,
    ) -> Result<(u64, u64), ConcreteReadError> {
        self.source_token_with_prior(None)
    }

    fn source_token_with_prior(
        &self,
        prior: Option<&version_probe::TransitionVersions>,
    ) -> Result<(u64, u64), ConcreteReadError> {
        self.ensure_durable_prior()?;
        if version_probe::observed_identity(&self.db, prior)? != self.durable_prior
            || self.persisted_sequence.get().is_some()
        {
            return Err(corrupt(
                "concrete transition source is not clean and committed",
            ));
        }
        Ok((self.writer_id, self.sequence.get()))
    }

    pub(in crate::concrete_state) fn begin_isolated_transition(
        &self,
    ) -> Result<ConcreteTransitionWriter, ConcreteReadError> {
        let source_token = self.transition_source_token()?;
        let next_period = self
            .prior
            .period
            .checked_next()
            .ok_or_else(|| corrupt("concrete transition prior period overflow"))?;
        Ok(ConcreteTransitionWriter {
            writer: Self {
                db: Arc::clone(&self.db),
                path: self.path.clone(),
                prior: self.prior,
                durable_prior: self.durable_prior,
                writer_id: NEXT_WRITER_ID.fetch_add(1, Ordering::Relaxed),
                sequence: Cell::new(0),
                persisted_sequence: Cell::new(None),
                phase_branches: None,
                transition_versions: None,
            },
            prepared: None,
            source_token,
            next_period,
        })
    }

    pub(in crate::concrete_state) fn prepare_transition_import(
        &self,
        sealed: SealedConcreteTransition,
    ) -> Result<PreparedConcreteState, ConcreteReadError> {
        if self.transition_source_token()? != sealed.source_token
            || sealed.prior != self.prior
            || self.prior.period.checked_next() != Some(sealed.next.period)
        {
            return Err(corrupt("concrete transition source is stale or foreign"));
        }
        let sequence = self
            .sequence
            .get()
            .checked_add(1)
            .ok_or_else(|| corrupt("concrete writer preparation sequence overflow"))?;
        Ok(PreparedConcreteState {
            prior: sealed.prior,
            next: sealed.next,
            writer_id: self.writer_id,
            sequence,
            changed_accounts: sealed.changed_accounts,
            storage_owners: sealed.storage_owners,
            accounts: None,
            rows: sealed.rows,
        })
    }

    pub(in crate::concrete_state) fn verify_transition_import(
        &self,
        prepared: &PreparedConcreteState,
    ) -> Result<(), ConcreteReadError> {
        let (writer_id, sequence) = self.transition_source_token()?;
        if prepared.writer_id != writer_id
            || sequence.checked_add(1) != Some(prepared.sequence)
            || prepared.prior != self.prior
            || self.prior.period.checked_next() != Some(prepared.next.period)
        {
            return Err(corrupt("certified concrete import is stale or foreign"));
        }
        Ok(())
    }

    pub(in crate::concrete_state) fn install_transition_sequence(
        &self,
        prepared: &PreparedConcreteState,
    ) {
        self.sequence.set(prepared.sequence);
    }

    pub(in crate::concrete_state) fn install_committed_identity(
        &mut self,
        committed: ConcreteStateIdentity,
    ) {
        self.prior = committed;
        self.durable_prior = committed;
    }
}
