//! Detached preparation and certified import into the live lifecycle.

use super::*;

impl PreparedConcreteTransition {
    /// Returns the cumulative staged row. An untouched account has no staged row.
    pub fn account_update(
        &self,
        address: [u8; 20],
    ) -> Result<Option<ConcreteRead<ConcreteAccountRecord>>, ConcreteReadError> {
        self.prepared.account_update(address)
    }

    /// Returns the derived final state identity.
    pub fn next_identity(&self) -> ConcreteStateIdentity {
        self.prepared.next_identity()
    }

    /// Returns the derived transaction checkpoint if preparation used the block overlay.
    pub fn overlay_transaction_checkpoint(&self) -> Option<ConcreteStateIdentity> {
        self.overlay_transaction_checkpoint
    }

    /// Returns the exact account changes from the final ordered phase.
    pub fn changed_accounts(&self) -> &[ConcreteObserverAccountChange] {
        &self.accounts
    }
}

impl ConcreteTransitionBuilder<'_> {
    #[cfg(feature = "production_integration_test")]
    #[doc(hidden)]
    pub fn integration_has_prepared_phase(&self) -> bool {
        self.writer.latest().is_ok()
    }

    #[cfg(feature = "production_integration_test")]
    #[doc(hidden)]
    pub fn integration_remove_prepared_account_version(&mut self, address: [u8; 20]) -> Vec<u8> {
        self.writer
            .remove_prepared_account_version_for_test(address)
    }

    #[cfg(feature = "production_integration_test")]
    #[doc(hidden)]
    pub fn integration_replace_prepared_account_version(
        &mut self,
        address: [u8; 20],
        replace: impl FnOnce(&[u8]) -> Vec<u8>,
    ) -> Vec<u8> {
        self.writer
            .replace_prepared_account_version_for_test(address, replace)
    }

    /// Reuses branch proofs within one phase. Across phases of this transition,
    /// account leaf encodings and branch digests require exact input matches.
    /// Each new proof checks the current nodes and versions. Durable account
    /// selections stay local to one preparation unless the caller also
    /// enables prior account reuse.
    pub fn enable_phase_proof_reuse(&mut self) {
        self.writer.enable_phase_proof_reuse();
    }

    /// Allows this isolated transition to reuse up to 256 small durable
    /// account rows while the prior and database sequence stay unchanged.
    /// Unpublished rows take priority. A phase can consume up to two verified
    /// execution reads for the same prepared state before writing accounts.
    /// The writer verifies the resulting rows against the new root.
    pub fn enable_prior_account_reuse(&mut self) {
        self.writer.enable_prior_account_reuse();
    }

    fn ensure_usable(&self) -> Result<(), ConcreteReadError> {
        if self.failed {
            return Err(corrupt("concrete transition preparation failed"));
        }
        self.writer.verify_source(self.owner)
    }

    /// Borrows the exact prior or latest prepared execution view.
    pub fn current_view(
        &self,
    ) -> Result<super::super::writer::ConcreteExecutionProbeView<'_>, ConcreteReadError> {
        if self.failed {
            return Err(corrupt("concrete transition preparation failed"));
        }
        self.writer.current_view(self.owner, self.imported)
    }

    /// Applies one ordered phase. A failed phase invalidates this builder.
    pub fn apply_phase(
        &mut self,
        delta: ConcreteObserverPhaseDelta,
    ) -> Result<ConcreteObserverPhaseOutput, ConcreteReadError> {
        if self.failed {
            return Err(corrupt("concrete transition preparation failed"));
        }
        match self.writer.apply_phase(self.owner, delta) {
            Ok(prepared) => Ok(transition_phase_output(prepared)),
            Err(error) => {
                self.failed = true;
                Err(error)
            }
        }
    }

    /// Materializes the block overlay at its first concrete checkpoint. The
    /// caller supplies a deletion only for an account live in the predecessor
    /// or at an earlier settled phase in the overlay.
    pub fn apply_initial_overlay(
        &mut self,
        delta: ConcreteBlockOverlayDelta,
    ) -> Result<(), ConcreteReadError> {
        match self
            .ensure_usable()
            .and_then(|()| self.writer.apply_initial_overlay(delta))
        {
            Ok(checkpoint) => {
                self.overlay_transaction_checkpoint = Some(checkpoint);
                Ok(())
            }
            Err(error) => {
                self.failed = true;
                Err(error)
            }
        }
    }

    /// Seals successful phases with their exact canonical execution marker.
    pub fn seal(self, marker_rlp: &[u8]) -> Result<PreparedConcreteTransition, ConcreteReadError> {
        self.ensure_usable()?;
        let marker = decode_concrete_execution_marker(marker_rlp).map_err(corrupt)?;
        validate_marker(&self.provenance, &marker)?;
        if marker.period != self.next_period.as_u64()
            || encode_concrete_execution_marker(&marker) != marker_rlp
        {
            return Err(corrupt(
                "concrete transition marker does not match its period",
            ));
        }
        let accounts = transition_phase_output(self.writer.latest()?).accounts;
        let prepared = self.writer.seal()?;
        Ok(PreparedConcreteTransition {
            prepared,
            provenance: self.provenance,
            marker_rlp: marker_rlp.to_vec(),
            overlay_transaction_checkpoint: self.overlay_transaction_checkpoint,
            accounts,
        })
    }
}

impl ConcreteStateLifecycle {
    fn ensure_clean_transition_source(&self) -> Result<(), ConcreteReadError> {
        self.ensure_usable()?;
        if self.pending.is_some()
            || !self.pending_rlp.is_empty()
            || self.observer_prepared.is_some()
            || self.legacy_prepared
            || !self.intermediate_content.is_empty()
        {
            return Err(corrupt("concrete transition requires a clean lifecycle"));
        }
        self.writer.transition_source_token()?;
        Ok(())
    }

    /// Starts isolated preparation without staging a durable marker.
    pub fn begin_transition(
        &self,
        next_period: FinalChainBlockNumber,
    ) -> Result<ConcreteTransitionBuilder<'_>, ConcreteReadError> {
        self.ensure_clean_transition_source()?;
        if concrete_identity(self.provenance.committed_state)
            .period
            .checked_next()
            != Some(next_period)
        {
            return Err(corrupt("concrete transition period must follow its prior"));
        }
        Ok(ConcreteTransitionBuilder {
            imported: self.imported_anchor.is_some(),
            owner: &self.writer,
            writer: self.writer.begin_isolated_transition()?,
            provenance: self.provenance.clone(),
            next_period,
            overlay_transaction_checkpoint: None,
            failed: false,
        })
    }

    /// Imports a sealed transition after application admission and durable intent.
    /// The caller must hold its application publication authority. Storage only
    /// checks source lineage and exact marker bytes; it grants no such authority.
    pub fn consume_prepared_transition(
        &mut self,
        prepared: PreparedConcreteTransition,
    ) -> Result<ConcreteObserverPhaseOutput, ConcreteReadError> {
        self.ensure_clean_transition_source()?;
        if prepared.provenance != self.provenance {
            return Err(corrupt("concrete transition lifecycle changed"));
        }
        let marker = decode_concrete_execution_marker(&prepared.marker_rlp).map_err(corrupt)?;
        validate_marker(&self.provenance, &marker)?;
        if marker.period != prepared.next_identity().period.as_u64()
            || encode_concrete_execution_marker(&marker) != prepared.marker_rlp
        {
            return Err(corrupt("concrete transition marker changed"));
        }
        let imported = self.writer.prepare_transition_import(prepared.prepared)?;
        let output = transition_phase_output(&imported);
        self.stage_execution(&prepared.marker_rlp)?;
        self.writer.install_transition_sequence(&imported);
        self.observer_prepared = Some(imported);
        Ok(output)
    }

    /// Validates the complete import and approval without staging a marker.
    pub fn prepare_certified_commit(
        &self,
        prepared: PreparedConcreteTransition,
        projection_hash: [u8; 32],
        catalog_rlp: Vec<u8>,
    ) -> Result<CertifiedConcreteCommit, ConcreteReadError> {
        self.ensure_clean_transition_source()?;
        if prepared.provenance != self.provenance {
            return Err(corrupt("certified concrete predecessor changed"));
        }
        let marker = decode_concrete_execution_marker(&prepared.marker_rlp).map_err(corrupt)?;
        validate_marker(&self.provenance, &marker)?;
        if encode_concrete_execution_marker(&marker) != prepared.marker_rlp
            || marker.period != prepared.next_identity().period.as_u64()
        {
            return Err(corrupt("certified concrete marker mismatch"));
        }
        let catalog = decode_concrete_storage_catalog(&catalog_rlp).map_err(corrupt)?;
        if !self
            .catalog
            .iter()
            .all(|slot| catalog.binary_search(slot).is_ok())
        {
            return Err(corrupt("certified concrete catalog mismatch"));
        }
        let catalog_hash = concrete_state_bytes_digest(&catalog_rlp);
        let provenance = FinalChainConcreteStateProvenance {
            identity: marker.identity,
            generation: marker.generation,
            plan_hash: marker.plan_hash,
            committed_state: lifecycle_state(prepared.next_identity()),
            transactions_hash: marker.transactions_hash,
            rewards_hash: marker.rewards_hash,
            projection_hash,
            catalog_hash,
        };
        let prior = self.observation()?;
        let imported = self.writer.prepare_transition_import(prepared.prepared)?;
        Ok(CertifiedConcreteCommit {
            prior,
            approval: ConcreteCommitApproval {
                marker_rlp: prepared.marker_rlp,
                provenance_rlp: encode_concrete_state_provenance(&provenance),
                catalog_rlp,
                projection_hash,
                catalog_hash,
            },
            prepared: imported,
        })
    }

    pub(crate) fn commit_certified_retaining(
        mut self,
        commit: CertifiedConcreteCommit,
    ) -> Result<(Self, ConcreteLifecycleObservation), ConcreteReadError> {
        self.writer.verify_transition_import(&commit.prepared)?;
        let mut observed = self.observation()?;
        if self.observer_prepared.is_some()
            || self.legacy_prepared
            || !self.intermediate_content.is_empty()
        {
            return Err(corrupt(
                "certified concrete commit requires clean preparation state",
            ));
        }
        if !observed.pending_marker_rlp.is_empty()
            && observed.pending_marker_rlp != commit.approval.marker_rlp
        {
            return Err(corrupt("certified concrete pending marker changed"));
        }
        observed.pending_marker_rlp.clear();
        if observed != commit.prior {
            return Err(corrupt("certified concrete import is stale"));
        }
        self.stage_execution(&commit.approval.marker_rlp)?;
        self.writer.install_transition_sequence(&commit.prepared);
        let observation =
            self.commit_prepared_inner(commit.prepared, commit.approval, |_, _, _, _, _, _| {})?;
        Ok((self, observation))
    }
}
