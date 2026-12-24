//! Concrete store preparation, publication, and recovery.

use super::*;
use rustaxa_types::validator_signals::rpc::PublicationPhase;

/// A storage-only preparation bound to one live owner scope.
pub struct PreparedCertifiedState {
    issuer: std::sync::Arc<()>,
    generation: u64,
    concrete: CertifiedConcreteCommit,
    intent: CertifiedPublicationIntent,
}

impl PreparedCertifiedState {
    /// Checks that storage prepared the marker and provenance approved by the application.
    pub fn verify_concrete_evidence(&self, marker: &[u8], provenance: &[u8]) -> Result<()> {
        ensure!(
            self.intent.marker == marker && self.intent.provenance == provenance,
            "CERTIFIED_STATE_APPROVED_EVIDENCE_MISMATCH"
        );
        Ok(())
    }
}

impl ApplicationConcreteState {
    /// Validates both store plans without creating a durable marker.
    #[allow(
        clippy::too_many_arguments,
        reason = "Certified state preparation checks the proposal and its independent storage inputs together."
    )]
    pub fn prepare_certified_state(
        &self,
        scope: &ApplicationReadScope<'_>,
        prepared: PreparedConcreteTransition,
        projection_hash: [u8; 32],
        catalog: Vec<u8>,
        primary: CertifiedPrimaryPlan,
        binding: CertifiedPublicationBinding,
    ) -> Result<PreparedCertifiedState> {
        ensure!(
            scope.matches_owner(&self.owner.key) && scope.is_current(),
            "CERTIFIED_STATE_OWNER"
        );
        ensure!(
            primary
                .reward_reset
                .as_ref()
                .is_none_or(
                    |(issuer, generation)| Arc::ptr_eq(issuer, &self.owner.key.issuer)
                        && *generation == scope.generation()
                ),
            "CERTIFIED_REWARD_RESET_STALE_PLAN"
        );
        let guard = self
            .lifecycle
            .lock()
            .map_err(|_| anyhow::anyhow!("APPLICATION_CONCRETE_LOCK_POISONED"))?;
        let lifecycle = guard
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("APPLICATION_CONCRETE_REOPEN_REQUIRED"))?;
        let concrete = lifecycle.prepare_certified_commit(prepared, projection_hash, catalog)?;
        let approval = concrete.approval();
        let intent = CertifiedPublicationIntent {
            binding,
            prior: decode_concrete_state_provenance(&concrete.prior().provenance_rlp)?,
            marker: approval.marker_rlp.clone(),
            provenance: approval.provenance_rlp.clone(),
            legacy_catalogs: None,
            primary,
        };
        ensure!(
            intent.binding().len() <= MAX_BYTES,
            "CERTIFIED_INTENT_BYTES"
        );
        let encoded = intent.encode();
        CertifiedPublicationIntent::decode(&encoded)?;
        // Only the reward reset path captures every predecessor under the
        // owner and generation checked above. Decoding loses that binding.
        if intent.primary.reward_reset.is_none() {
            intent.primary.validate_predecessors(&self.owner.storage)?;
        }
        ensure!(
            self.owner
                .storage
                .get_raw(Column::Status, PBFT_CERTIFIED_INTENT_KEY)?
                .is_none(),
            "CERTIFIED_INTENT_ALREADY_PENDING"
        );
        Ok(PreparedCertifiedState {
            issuer: std::sync::Arc::clone(&self.owner.key.issuer),
            generation: scope.generation(),
            concrete,
            intent,
        })
    }

    /// Holds the same coordinator gate across success-only native state installation.
    #[doc(hidden)]
    pub fn publish_certified_state_retaining_scope<'owner>(
        &self,
        scope: ApplicationReadScope<'owner>,
        prepared: PreparedCertifiedState,
        stop: u8,
        signals: &mut PublicationSignals,
    ) -> Result<(
        ConcreteStateIdentity,
        ApplicationReadScope<'owner>,
        Option<u64>,
    )> {
        #[cfg(feature = "production_integration_test")]
        ensure!(stop <= 4, "CERTIFIED_TEST_STOP_POINT");
        #[cfg(not(feature = "production_integration_test"))]
        ensure!(stop == 0, "CERTIFIED_TEST_STOP_POINT");
        ensure!(
            scope.matches_owner(&self.owner.key)
                && scope.generation() == prepared.generation
                && std::sync::Arc::ptr_eq(&prepared.issuer, &self.owner.key.issuer),
            "CERTIFIED_STATE_STALE_OWNER"
        );
        let mut lifecycle = self
            .lifecycle
            .lock()
            .map_err(|_| anyhow::anyhow!("APPLICATION_CONCRETE_LOCK_POISONED"))?;
        ensure!(
            lifecycle
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("APPLICATION_CONCRETE_REOPEN_REQUIRED"))?
                .observation()?
                == *prepared.concrete.prior(),
            "CERTIFIED_STATE_CONCRETE_CHANGED"
        );
        let raw = prepared.intent.encode();
        // Preparation captured or rechecked every predecessor before permit consumption.
        // The same issuer and generation exclude intervening primary writes.
        // Recovery has no such scope and checks each row again in batch().
        let mut final_batch = self.owner.storage.create_write_batch();
        for row in &prepared.intent.primary.rows {
            row.append(&self.owner.storage, &mut final_batch)?;
        }
        let reward_reset = prepared
            .intent
            .primary
            .reward_reset
            .is_some()
            .then(|| self.owner.storage.lock_extra_reward_votes())
            .transpose()?;
        ensure!(
            reward_reset.is_none()
                || self.owner.storage.extra_reward_votes_reset_generation() < u64::MAX,
            "CERTIFIED_REWARD_RESET_GENERATION_EXHAUSTED"
        );
        self.owner.storage.batch_delete_raw(
            &mut final_batch,
            Column::Status,
            PBFT_CERTIFIED_INTENT_KEY,
        )?;
        let mut intent_batch = self.owner.storage.create_write_batch();
        self.owner.storage.batch_put_raw(
            &mut intent_batch,
            Column::Status,
            PBFT_CERTIFIED_INTENT_KEY,
            &raw,
        )?;
        let mut effects = scope.begin_owned_effects()?;
        signals.complete();
        let result = (|| {
            signals.start(PublicationPhase::PrimaryIntent);
            effects.commit_batch(&self.owner.storage, intent_batch, true)?;
            signals.complete();
            ensure!(stop != 1, "CERTIFIED_TEST_AFTER_INTENT");
            signals.start(PublicationPhase::ConcreteDurability);
            let mut owned = lifecycle
                .take()
                .ok_or_else(|| anyhow::anyhow!("APPLICATION_CONCRETE_REOPEN_REQUIRED"))?;
            owned.stage_execution(&prepared.intent.marker)?;
            ensure!(stop != 2, "CERTIFIED_TEST_AFTER_CONCRETE_MARKER");
            let (successor, committed) = owned.commit_certified_retaining(prepared.concrete)?;
            ensure!(
                committed.committed == prepared.intent.next_identity()?
                    && committed.provenance_rlp == prepared.intent.provenance,
                "CERTIFIED_CONCRETE_COMMIT_MISMATCH"
            );
            signals.complete();
            ensure!(stop != 3, "CERTIFIED_TEST_AFTER_CONCRETE_COMMIT");
            signals.start(PublicationPhase::Finalization);
            effects.commit_batch(&self.owner.storage, final_batch, true)?;
            signals.mark_durable();
            signals.complete();
            ensure!(stop != 4, "CERTIFIED_TEST_AFTER_PRIMARY_COMMIT");
            signals.start(PublicationPhase::Install);
            Ok((successor, committed.committed))
        })();
        match result {
            Ok((successor, committed)) => {
                let scope = effects.finish()?;
                let reset_generation = reward_reset.map(|reset| reset.record_committed_reset());
                *lifecycle = Some(successor);
                Ok((committed, scope, reset_generation))
            }
            Err(error) => {
                effects.poison();
                Err(error)
            }
        }
    }
}

impl CertifiedPublicationIntent {
    fn check_recovery_state(&self, observed: &crate::ConcreteLifecycleObservation) -> Result<bool> {
        // Opening the lifecycle verifies the stored catalog against the exact
        // canonical provenance. Legacy intents also carry both original images.
        let is_prior = observed.provenance_rlp == encode_concrete_state_provenance(&self.prior)
            && self
                .legacy_catalogs
                .as_ref()
                .is_none_or(|(prior, _)| prior == &observed.catalog_rlp);
        let is_next = observed.provenance_rlp == self.provenance
            && self
                .legacy_catalogs
                .as_ref()
                .is_none_or(|(_, next)| next == &observed.catalog_rlp)
            && observed.pending_marker_rlp.is_empty();
        ensure!(is_prior || is_next, "CERTIFIED_RECOVERY_CONCRETE_CONFLICT");
        ensure!(
            observed.pending_marker_rlp.is_empty() || observed.pending_marker_rlp == self.marker,
            "CERTIFIED_RECOVERY_MARKER_CONFLICT"
        );
        Ok(is_next)
    }

    /// Pins certificate checks to the prior FinalChain head when concrete commit
    /// already advanced or its matching pending marker is still present.
    pub fn recovery_reader_source(
        &self,
        lifecycle: &ConcreteStateLifecycle,
    ) -> Result<crate::ConcreteStateReaderSource> {
        let observed = lifecycle.observation()?;
        self.check_recovery_state(&observed)?;
        let pending =
            (!observed.pending_marker_rlp.is_empty()).then_some(observed.pending_marker_rlp);
        Ok(lifecycle.reader_source().for_recovery(
            self.prior_committed(),
            observed.committed,
            pending,
        ))
    }
}

impl ApplicationOwner {
    /// Resolves an exact durable intent before clients exist. The application
    /// must independently qualify its certificate, configuration and schedule.
    /// Returns whether recovery advances the durable primary head.
    pub fn recover_certified_state(
        &self,
        read: ApplicationReadScope<'_>,
        lifecycle: &mut ConcreteStateLifecycle,
        intent: CertifiedPublicationIntent,
    ) -> Result<bool> {
        ensure!(
            read.matches_owner(&self.key) && read.is_current(),
            "CERTIFIED_RECOVERY_OWNER_SCOPE"
        );
        let raw = intent.encode();
        let current = crate::db::DbReader::get(
            self.storage.as_ref(),
            Column::Status,
            PBFT_CERTIFIED_INTENT_KEY,
        )?;
        ensure!(
            current.as_ref().map(|p| p.as_ref()) == Some(raw.as_slice()),
            "CERTIFIED_RECOVERY_INTENT_CHANGED"
        );
        let observed = lifecycle.observation()?;
        let is_next = intent.check_recovery_state(&observed)?;
        let mut batch = if is_next {
            intent.primary.batch(&self.storage)?
        } else {
            drop(intent.primary.batch(&self.storage)?);
            self.storage.create_write_batch()
        };
        self.storage
            .batch_delete_raw(&mut batch, Column::Status, PBFT_CERTIFIED_INTENT_KEY)?;
        let mut effects = read.begin_owned_effects()?;
        let result = (|| {
            if !is_next && !observed.pending_marker_rlp.is_empty() {
                effects.note_write_attempt();
                lifecycle.discard_execution(&intent.marker)?;
            }
            effects.commit_batch(&self.storage, batch, true)
        })();
        if result.is_err() {
            effects.poison();
        }
        if result.is_ok() {
            drop(effects.finish()?);
        }
        result.map(|()| is_next)
    }
}
