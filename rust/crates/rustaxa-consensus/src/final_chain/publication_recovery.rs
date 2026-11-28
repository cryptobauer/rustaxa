//! Validates and recovers a pending external EVM publication.

use super::*;

impl FinalChain {
    /// Verifies that an execution leaf's commit intent is the exact durable
    /// pending publication accepted by this FinalChain generation.
    ///
    /// Reads and validates the existing marker codec, compares every durable
    /// intent field, and requires the published descriptor still to equal its
    /// prior state. The nonzero process-local epoch is deliberately absent from
    /// the marker: the execution leaf must separately validate it against its
    /// live owner before calling this method. Missing/corrupt markers, a zero
    /// epoch, a foreign durable intent or an advanced head are errors.
    /// This read does not prepare an intent, commit concrete state or
    /// publish application storage; the application pipeline retains ownership.
    /// The caller must stay inside that owner's serialized lifecycle: this
    /// observation is not an authorization token safe across concurrent writers.
    pub fn validate_pending_external_evm_commit(
        &self,
        intent: &FinalChainExternalEvmStateCommitIntent,
    ) -> Result<(), anyhow::Error> {
        anyhow::ensure!(
            intent.state_api_epoch != 0,
            "FINAL_CHAIN_STATE_API_EPOCH_MISMATCH"
        );
        let scheduler = self
            .reward_scheduler_runtime
            .lock()
            .map_err(|_| anyhow::anyhow!("final-chain reward scheduler lock poisoned"))?;
        let raw = self
            .storage
            .final_chain()
            .external_evm_pending_publication_raw()?
            .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_CONCRETE_PENDING_INTENT_MISSING"))?;
        let marker = decode_external_evm_pending_publication_marker(&raw)?;
        // Runtime epochs do not survive serialization or restart. Restore the
        // omitted epoch only after validating the exact armed runtime binding.
        let mut durable_intent = marker.state_commit_intent.clone();
        anyhow::ensure!(
            durable_intent.state_api_epoch == 0 && intent.state_api_epoch != 0,
            "FINAL_CHAIN_CONCRETE_PENDING_INTENT_EPOCH_INVALID"
        );
        scheduler.validate_pending_publication(reward_scheduler_publication_binding(
            &marker,
            intent.state_api_epoch,
        )?)?;
        durable_intent.state_api_epoch = intent.state_api_epoch;
        anyhow::ensure!(
            durable_intent == *intent,
            "FINAL_CHAIN_CONCRETE_PENDING_INTENT_MISMATCH"
        );
        anyhow::ensure!(
            self.committed_state_descriptor()? == intent.prior_state,
            "FINAL_CHAIN_CONCRETE_PENDING_INTENT_PRIOR_MISMATCH"
        );
        Ok(())
    }

    /// Deletes one exact uncommitted publication marker only after scheduler
    /// lifecycle evidence proves StateAPI was reconstructed.
    pub(crate) fn clear_uncommitted_external_evm_pending_publication_marker(
        &self,
        expected_request_id: [u8; 32],
        observed_state_api_epoch: u64,
    ) -> Result<(), anyhow::Error> {
        let scheduler = self
            .reward_scheduler_runtime
            .lock()
            .map_err(|_| anyhow::anyhow!("final-chain reward scheduler lock poisoned"))?;
        let raw = self
            .storage
            .final_chain()
            .external_evm_pending_publication_raw()?
            .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_CONCRETE_PENDING_PUBLICATION_MISSING"))?;
        let marker = decode_external_evm_pending_publication_marker(&raw)?;
        anyhow::ensure!(
            marker.plan.request_id == expected_request_id
                && marker.state_commit_intent.request_id == expected_request_id,
            "FINAL_CHAIN_CONCRETE_PENDING_PUBLICATION_REQUEST_MISMATCH"
        );
        scheduler.validate_uncommitted_clear(
            marker.state_commit_intent.state_api_epoch,
            observed_state_api_epoch,
        )?;
        self.storage
            .final_chain()
            .delete_external_evm_pending_publication()
    }

    /// Reconciles the Rust marker, when present, after an exact verified
    /// StateAPI discard and completes the scheduler reset.
    ///
    /// Marker absence is accepted only through the retained verified-discard
    /// evidence. This is used for execution or reward failures that occur
    /// before Rust writes a publication marker.
    pub(crate) fn complete_reward_scheduler_verified_discard_cleanup(
        &self,
        expected_request_id: [u8; 32],
        observed_state_api_epoch: u64,
    ) -> Result<(), anyhow::Error> {
        let mut scheduler = self
            .reward_scheduler_runtime
            .lock()
            .map_err(|_| anyhow::anyhow!("final-chain reward scheduler lock poisoned"))?;
        if let Some(raw) = self
            .storage
            .final_chain()
            .external_evm_pending_publication_raw()?
        {
            let marker = decode_external_evm_pending_publication_marker(&raw)?;
            anyhow::ensure!(
                marker.plan.request_id == expected_request_id
                    && marker.state_commit_intent.request_id == expected_request_id,
                "FINAL_CHAIN_CONCRETE_PENDING_PUBLICATION_REQUEST_MISMATCH"
            );
            scheduler.validate_uncommitted_clear(
                marker.state_commit_intent.state_api_epoch,
                observed_state_api_epoch,
            )?;
            self.storage
                .final_chain()
                .delete_external_evm_pending_publication()?;
        }
        scheduler.complete_verified_discard_recovery(observed_state_api_epoch)
    }

    /// Reports whether native storage has a durable concrete-state publication
    /// to arbitrate during application-root recovery.
    pub(crate) fn has_external_evm_pending_publication(&self) -> Result<bool, anyhow::Error> {
        Ok(self
            .storage
            .final_chain()
            .external_evm_pending_publication_raw()?
            .is_some())
    }

    /// Recovers a pending external-EVM FinalChain publication after restart.
    ///
    /// Rust only publishes when the durable marker matches the external
    /// `StateAPI` committed descriptor supplied by the C++ boundary. If the
    /// external descriptor is still before the marker period, the staged commit
    /// did not become durable and the marker is removed without publishing. A
    /// descriptor for the marker period with a different root, or a descriptor
    /// beyond the marker period while FinalChain is missing the block, is
    /// rejected and leaves the marker intact for operator/debug visibility.
    pub(crate) fn recover_external_evm_pending_publication(
        &self,
        committed_period: u64,
        committed_state_root: [u8; 32],
        observed_concrete_provenance_rlp: Vec<u8>,
        pending_concrete_marker_rlp: Vec<u8>,
        state_api_epoch: u64,
    ) -> Result<FinalChainExternalEvmPublicationReport, anyhow::Error> {
        let Some(raw) = self
            .storage
            .final_chain()
            .external_evm_pending_publication_raw()?
        else {
            return Ok(FinalChainExternalEvmPublicationReport {
                status: FINAL_CHAIN_EVM_PUBLICATION_STATUS_ALREADY_APPLIED,
                period: committed_period.into(),
                ..Default::default()
            });
        };
        let marker = match decode_external_evm_pending_publication_marker(&raw) {
            Ok(marker) => marker,
            Err(error) => {
                return Ok(FinalChainExternalEvmPublicationReport {
                    status: FINAL_CHAIN_EVM_PUBLICATION_STATUS_REJECTED,
                    error_code: format!(
                        "FINAL_CHAIN_EVM_PENDING_PUBLICATION_MARKER_INVALID: {error:#}"
                    ),
                    ..Default::default()
                });
            }
        };
        let finalized_head = self.committed_state_descriptor()?;
        let finalized_block_hash = self
            .block_hash(marker.plan.period)?
            .map(|hash| h256_from_slice(&hash, "external EVM recovery existing block hash"))
            .transpose()?
            .map(Into::into);
        let finalized_block_state = self
            .storage
            .final_chain()
            .block_header_raw(marker.plan.period.as_u64())?
            .map(|raw| {
                let header =
                    StoredFinalChainBlockHeader::try_from(StoredBlockHeaderRlp::new(&raw))?;
                Ok::<_, anyhow::Error>(FinalChainExternalEvmCommittedStateDescriptor {
                    period: marker.plan.period,
                    state_root: header.state_root.into(),
                })
            })
            .transpose()?;
        let intent = &marker.state_commit_intent;
        let lifecycle_id = final_chain_external_evm_lifecycle_id(
            intent.request_id,
            intent.plan_id,
            intent.period,
            intent.publication_block_hash,
            intent.prior_state,
            intent.post_transaction_state_root,
            intent.post_rewards_state_root,
        );
        let recovery_fact = FinalChainExternalEvmRecoveryFact {
            lifecycle_id,
            request_id: intent.request_id,
            plan_id: intent.plan_id,
            period: intent.period,
            publication_block_hash: intent.publication_block_hash,
            prior_state: intent.prior_state,
            post_transaction_state_root: intent.post_transaction_state_root,
            post_rewards_state_root: intent.post_rewards_state_root,
            finalized_head,
            finalized_block_hash,
            finalized_block_state,
            committed_state: Some(FinalChainExternalEvmCommittedStateDescriptor {
                period: committed_period.into(),
                state_root: committed_state_root,
            }),
            expected_concrete_marker_rlp: intent.concrete_marker_rlp.clone(),
            expected_concrete_provenance_rlp: intent.concrete_provenance_rlp.clone(),
            observed_concrete_provenance_rlp,
            pending_concrete_marker_rlp: pending_concrete_marker_rlp.clone(),
        };
        let recovery = validate_external_evm_recovery_fact(&recovery_fact);
        if recovery.status == FINAL_CHAIN_EVM_RECOVERY_DECISION_CLEAR_UNCOMMITTED {
            if !pending_concrete_marker_rlp.is_empty() {
                let discard = external_evm_recovery_discard_request(
                    &recovery_fact,
                    &recovery,
                    state_api_epoch,
                )?;
                let concrete_chain_identity =
                    decode_concrete_execution_marker(&discard.concrete_marker_rlp)?
                        .identity
                        .chain_id;
                return Ok(FinalChainExternalEvmPublicationReport {
                    request_id: marker.plan.request_id,
                    plan_id: marker.plan.plan_id,
                    period: marker.plan.period,
                    block_hash: marker.plan.block_hash,
                    account_snapshot_status: marker.account_snapshot_status,
                    status: FINAL_CHAIN_EVM_PUBLICATION_STATUS_REJECTED,
                    error_code: "FINAL_CHAIN_EVM_RECOVERY_EXACT_DISCARD_REQUIRED".to_string(),
                    recovery_discard_required: true,
                    recovery_request_id: discard.request_id,
                    recovery_period: discard.period,
                    recovery_concrete_marker_rlp: discard.concrete_marker_rlp,
                    recovery_marker_hash: discard.marker_hash,
                    recovery_prior_state: discard.prior_state,
                    recovery_concrete_chain_identity: concrete_chain_identity,
                    ..Default::default()
                });
            }
            self.clear_uncommitted_external_evm_pending_publication_marker(
                marker.plan.request_id,
                state_api_epoch,
            )?;
            return Ok(FinalChainExternalEvmPublicationReport {
                request_id: marker.plan.request_id,
                plan_id: marker.plan.plan_id,
                period: marker.plan.period,
                block_hash: marker.plan.block_hash,
                account_snapshot_status: marker.account_snapshot_status,
                status: FINAL_CHAIN_EVM_PUBLICATION_STATUS_ALREADY_APPLIED,
                ..Default::default()
            });
        }
        if recovery.status == FINAL_CHAIN_EVM_RECOVERY_DECISION_ALREADY_PUBLISHED {
            let scheduler_binding = reward_scheduler_publication_binding(&marker, state_api_epoch)?;
            let mut scheduler = self
                .reward_scheduler_runtime
                .lock()
                .map_err(|_| anyhow::anyhow!("final-chain reward scheduler lock poisoned"))?;
            scheduler.validate_recovery_publication(state_api_epoch, scheduler_binding)?;
            let report = self.publish_external_evm_publication_inner(
                marker.plan.clone(),
                FinalChainExternalEvmCommitDecision {
                    request_id: marker.state_commit_intent.request_id,
                    plan_id: marker.state_commit_intent.plan_id,
                    decision_id: final_chain_external_evm_commit_decision_id(
                        marker.state_commit_intent.request_id,
                        marker.state_commit_intent.plan_id,
                        marker.state_commit_intent.period,
                        marker.state_commit_intent.publication_block_hash,
                    ),
                    period: marker.state_commit_intent.period,
                    publication_block_hash: marker.state_commit_intent.publication_block_hash,
                    status: FINAL_CHAIN_EVM_COMMIT_DECISION_READY_TO_PUBLISH,
                    error_code: String::new(),
                },
                false,
            )?;
            if report.status != FINAL_CHAIN_EVM_PUBLICATION_STATUS_ALREADY_APPLIED
                || !report.error_code.is_empty()
            {
                return Ok(report);
            }
            scheduler.install_recovered_publication(state_api_epoch, scheduler_binding)?;
            self.storage
                .final_chain()
                .delete_external_evm_pending_publication()?;
            return Ok(report);
        }
        if recovery.status != FINAL_CHAIN_EVM_RECOVERY_DECISION_READY_TO_PUBLISH {
            return Ok(rejected_external_evm_publication_report(
                &marker.plan,
                recovery.error_code,
            ));
        }

        let scheduler_binding = reward_scheduler_publication_binding(&marker, state_api_epoch)?;
        let mut scheduler = self
            .reward_scheduler_runtime
            .lock()
            .map_err(|_| anyhow::anyhow!("final-chain reward scheduler lock poisoned"))?;
        scheduler.validate_recovery_publication(state_api_epoch, scheduler_binding)?;

        let report = self.publish_external_evm_publication_inner(
            marker.plan.clone(),
            FinalChainExternalEvmCommitDecision {
                request_id: marker.state_commit_intent.request_id,
                plan_id: marker.state_commit_intent.plan_id,
                decision_id: final_chain_external_evm_commit_decision_id(
                    marker.state_commit_intent.request_id,
                    marker.state_commit_intent.plan_id,
                    marker.state_commit_intent.period,
                    marker.state_commit_intent.publication_block_hash,
                ),
                period: marker.state_commit_intent.period,
                publication_block_hash: marker.state_commit_intent.publication_block_hash,
                status: FINAL_CHAIN_EVM_COMMIT_DECISION_READY_TO_PUBLISH,
                error_code: String::new(),
            },
            false,
        )?;
        if matches!(
            report.status,
            FINAL_CHAIN_EVM_PUBLICATION_STATUS_APPLIED
                | FINAL_CHAIN_EVM_PUBLICATION_STATUS_ALREADY_APPLIED
        ) && report.error_code.is_empty()
        {
            scheduler.install_recovered_publication(state_api_epoch, scheduler_binding)?;
            self.storage
                .final_chain()
                .delete_external_evm_pending_publication()?;
        }
        Ok(report)
    }
}
