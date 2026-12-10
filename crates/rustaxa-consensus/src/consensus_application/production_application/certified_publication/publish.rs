//! Rechecks certified inputs and publishes paired state through the production owner.

use super::*;
use crate::concrete_state_projection::FinalChainConcreteProjectionVersion;
use rustaxa_storage::application_control::{CertifiedPublicationBinding, PublicationSignals};
use rustaxa_types::validator_signals::rpc::PublicationPhase;

impl BoundConsensusApplication {
    /// Consumes actual checked computation, rechecks its sources, and retires
    /// the graph before the first write. Only a qualified live successor can
    /// reactivate it. No host callback is used.
    #[doc(hidden)]
    #[allow(
        clippy::too_many_arguments,
        reason = "Publication checks the certificate, prepared state, and current owner together."
    )]
    pub fn publish_verified_transition(
        &self,
        authority: &ProductionOwnerPublicationAuthority,
        evidence: VerifiedCertificateEvidence,
        concrete: PreparedConcreteTransition,
        native: FinalChainFinishedNativeTransition,
        projection: FinalChainConcreteStateProjection,
        system_transactions: &[Vec<u8>],
        pillar: Option<(ConcreteStateIdentity, [u8; 32], [u8; 32])>,
        native_replay: (
            &crate::native_projection_context::FinalChainNativeProjectionContext,
            &crate::native_projection_context::FinalChainLifecycleAuthority,
        ),
        marker: Vec<u8>,
        results: Vec<FinalChainEvmTransactionResult>,
        stop: u8,
        signals: &mut PublicationSignals,
    ) -> Result<ConcreteStateIdentity> {
        #[cfg(not(feature = "production_integration_test"))]
        ensure!(stop == 0, "PRODUCTION_TEST_STOP_UNAVAILABLE");
        let action = self.source.read_class(GateClass::Publication)?;
        let facts = evidence.request.context().facts();
        let period = facts.period.as_u64();
        let logical = projection.version == FinalChainConcreteProjectionVersion::LogicalEffects;
        signals.bind(action.guard.mark_publication(period), period);
        signals.start(PublicationPhase::Preparation);
        action.validate(self)?;
        authority.validate(self)?;
        let observation = self.source.concrete_state.observation(&action.guard)?;
        ensure!(
            Arc::ptr_eq(&evidence.issuer, &self.source.identity)
                && facts.state_api_epoch == self.transition_policy.epoch
                && facts.prior == observation.committed
                && facts.concrete_generation == observation.generation
                && facts.concrete_provenance_digest
                    == super::transition_preparation::digest(&observation.provenance_rlp)
                && self.is_current_concrete_observation(&observation)?
                && facts.schedule == self.source.schedule
                && read_committed_identity(&self.core.storage)? == facts.prior
                && concrete.next_identity().period == facts.period
                && concrete.next_identity().state_root == projection.post_rewards_state.root,
            "PRODUCTION_PUBLICATION_STALE_OR_FOREIGN_SOURCE"
        );
        ensure!(
            concrete.overlay_transaction_checkpoint()
                == logical.then_some(ConcreteStateIdentity {
                    period: facts.period,
                    state_root: projection.post_transaction_state.root,
                }),
            "PRODUCTION_PUBLICATION_TRANSACTION_CHECKPOINT_MISMATCH"
        );
        // Scheduled publication rechecks its concrete predecessor, exact inputs,
        // certificate and native source under this reservation.
        ensure!(
            evidence.scheduler_selected || facts.owner_generation == action.generation,
            "PRODUCTION_PUBLICATION_STALE_OR_FOREIGN_SOURCE"
        );
        let synced = evidence.synced.as_ref();
        if let Some(selection) = synced
            && !self.core.pbft.sync_front_matches(&selection.queue)
        {
            return Err(ScheduledCertificateStale.into());
        }
        let inputs = capture(self, evidence.request.snapshot().block_rlp(), synced)?;
        let reward = reward_votes(self, evidence.request.snapshot().block_rlp())?;
        let snapshot = inputs.into_snapshot(
            evidence.request.context(),
            reward.0,
            super::transition_preparation::limits(),
        )?;
        let original = evidence.request.snapshot();
        ensure!(
            snapshot.digest() == original.digest()
                && snapshot.block_rlp() == original.block_rlp()
                && snapshot.dag_blocks() == original.dag_blocks()
                && snapshot.transactions() == original.transactions()
                && snapshot.finalized_exclusions() == original.finalized_exclusions()
                && snapshot.reward_votes() == original.reward_votes(),
            "PRODUCTION_PUBLICATION_ORDERED_INPUT_CHANGED"
        );
        let expected_marker =
            rustaxa_types::concrete_lifecycle::FinalChainConcreteExecutionMarker {
                identity: observation.identity,
                generation: observation
                    .generation
                    .checked_add(1)
                    .context("PRODUCTION_GENERATION_OVERFLOW")?,
                plan_hash: projection.version.plan_hash(evidence.request.digest()),
                period: facts.period.as_u64(),
                prior_state: crate::concrete_state_projection::FinalChainConcreteState {
                    period: observation.committed.period.as_u64(),
                    root: observation.committed.state_root,
                },
                transactions_hash: snapshot.digest(),
                rewards_hash: super::transition_preparation::digest(
                    &snapshot.reward_votes().concat(),
                ),
            };
        ensure!(
            rustaxa_types::codec::rlp::concrete_lifecycle::encode_concrete_execution_marker(
                &expected_marker
            ) == marker,
            "PRODUCTION_PUBLICATION_MARKER_SOURCE_MISMATCH"
        );
        let cert = Rlp::new(&evidence.encoded);
        let round: u64 = cert.val_at(3)?;
        let current = retained_certificate_context(
            self,
            evidence.request.snapshot().block_rlp(),
            synced.map_or(CertificateInput::Verified(round), CertificateInput::Synced),
        )?;
        if evidence.scheduler_selected && current.encoded != evidence.encoded {
            return Err(ScheduledCertificateStale.into());
        }
        ensure!(
            current.encoded == evidence.encoded,
            "PRODUCTION_PUBLICATION_CERTIFICATE_CHANGED"
        );
        let current_native = match self.core.final_chain.capture_native_predecessor(
            facts.period,
            NativePredecessorLimits {
                max_retained_source_bytes: NATIVE_SOURCE_LIMIT,
            },
        )? {
            NativePredecessorCapture::Ready(source) => source,
            NativePredecessorCapture::Unavailable(reason) => {
                return Err(ProductionPreparationUnavailable(format!("{reason:?}")).into());
            }
        };
        ensure!(
            current_native.source_digest() == facts.native_prior_digest,
            "PRODUCTION_PUBLICATION_NATIVE_SOURCE_CHANGED"
        );
        let votes = cert
            .at(6)?
            .iter()
            .map(|v| v.as_val::<Vec<u8>>().map_err(anyhow::Error::from))
            .collect::<Result<Vec<_>>>()?;
        let request = if let Some(selection) = synced {
            crate::pbft_application_finalization::PbftApplicationFinalizationRequest {
                period_data_rlp: selection.queue.period_data_rlp.clone(),
                current_cert_vote_rlps: votes,
                synchronous: true,
            }
        } else {
            crate::pbft_application_finalization::build_certified_application_finalization_request(
                &self.core.pbft,
                &self.core.dag_transaction,
                snapshot.block_rlp().to_vec(),
                votes,
                true,
            )?
        };
        let anchor_hash = snapshot.link().pivot_dag_block_hash;
        let anchor_rlp = if anchor_hash.is_zero() {
            &[][..]
        } else {
            snapshot
                .dag_blocks()
                .iter()
                .find(|block| block.hash == anchor_hash)
                .context("PRODUCTION_CERTIFIED_DAG_ANCHOR_UNAVAILABLE")?
                .block_rlp
                .as_slice()
        };
        let proposal_period_update = self
            .core
            .runtime
            .proposal_period_dag_level_update(anchor_rlp)?;
        if logical {
            self.verify_logical_projection_final_accounts(
                &action,
                facts.prior,
                &concrete,
                &projection,
            )?;
        }
        let (plan, mut batch, scheduler) = native.prepare_owner_publication(
            &self.core.final_chain,
            &evidence.request,
            &request.period_data_rlp,
            proposal_period_update,
            current.blocks_per_year,
            &marker,
            &projection,
            system_transactions,
            native_replay,
            &results,
        )?;
        let live_cache = self.core.final_chain.prepare_owner_cache_install(
            &plan,
            scheduler,
            facts.state_api_epoch,
        )?;
        let nonces = self.prepare_owner_finalized_nonces(&action, facts.prior, &concrete)?;
        let retention = self
            .core
            .pbft
            .process_synced_policy()
            .recently_finalized_factor
            .saturating_mul(self.core.final_chain.dpos_delegation_delay());
        let dag_successor = self.core.dag_transaction.prepare_owner_dag_successor(
            anchor_hash,
            facts.period.as_u64(),
            snapshot.dag_blocks(),
            &request.period_data_rlp,
            retention,
            nonces,
            &mut batch,
        )?;
        let pillar_anchor = match (self.scheduled_pillar_checkpoint(&evidence)?, pillar) {
            (None, None) => None,
            (Some(expected), Some((identity, bridge_root, bridge_epoch))) => {
                let (_, checkpoint) = self
                    .source
                    .finalized_state_identities(Some(expected))?
                    .context("PRODUCTION_PILLAR_CHECKPOINT_MISSING")?;
                ensure!(
                    identity == checkpoint,
                    "PRODUCTION_PILLAR_CHECKPOINT_CHANGED"
                );
                Some(
                    crate::pbft_application_finalization::prepare_owner_pillar_anchor(
                        &self.core.pbft,
                        &self.core.final_chain,
                        facts.period.as_u64(),
                        checkpoint.state_root,
                        bridge_root,
                        bridge_epoch,
                    )?,
                )
            }
            _ => bail!("PRODUCTION_PILLAR_CHECKPOINT_REPORT_MISMATCH"),
        };
        let finalization = self.core.pbft.append_owner_finalization(
            &self.core.dag_transaction,
            request,
            &mut batch,
            evidence.scheduler_selected,
            pillar_anchor,
        )?;
        let next_generation = observation
            .generation
            .checked_add(1)
            .context("PRODUCTION_CONCRETE_GENERATION_EXHAUSTED")?;

        check_rule_binding(&self.core.storage, &self.source.schedule)?;
        self.core.storage.batch_put_raw(
            &mut batch,
            Column::Status,
            RULE_KEY,
            &rule_bytes(&self.source.schedule),
        )?;
        let reward = finalization.reward;
        let cursor = crate::pbft_vote_runtime::RewardVoteCursor {
            period: reward.period,
            round: reward.round,
            step: reward.step,
            block_hash: reward.block_hash,
        };
        let primary = self
            .source
            .owner
            .prepare_certified_primary_with_reward_reset(&action.guard, &batch, reward)?;
        let catalog = encode_concrete_storage_catalog(projection.storage.iter().map(|s| {
            ConcreteStorageSlot {
                address: s.contract,
                key: s.key,
            }
        }));
        let mut binding = RlpStream::new_list(if logical { 9 } else { 8 });
        binding
            .append(&(projection.version as u64))
            .append(&facts.schedule.genesis().as_slice())
            .append(&self.production_configuration.digest().as_slice())
            .append(&self.source.schedule.digest().as_slice())
            .append(&snapshot.block_rlp())
            .append(&round)
            .append(&evidence.encoded)
            .append(&evidence.request_digest().as_slice());
        if logical {
            LogicalProjectionBinding {
                projection: plan.concrete_projection_hash,
                prior_provenance: facts.concrete_provenance_digest,
                next_provenance: super::transition_preparation::digest(
                    &plan.concrete_provenance_rlp,
                ),
            }
            .append(&mut binding);
        }
        let raw_binding = binding.out().to_vec();
        let binding = if logical {
            CertifiedPublicationBinding::LogicalEffects(raw_binding)
        } else {
            CertifiedPublicationBinding::TrieRoots(raw_binding)
        };
        let prepared = self.source.concrete_state.prepare_certified_state(
            &action.guard,
            concrete,
            plan.concrete_projection_hash,
            catalog,
            primary,
            binding,
        )?;
        if logical {
            prepared.verify_concrete_evidence(&marker, &plan.concrete_provenance_rlp)?;
        }
        action.validate(self)?;
        let permit = self
            .publication_predecessor()?
            .permit
            .take()
            .context("PRODUCTION_PUBLICATION_AUTHORITY_CONSUMED")?;
        ensure!(
            permit.concrete_generation == observation.generation,
            "PRODUCTION_PUBLICATION_AUTHORITY_MISMATCH"
        );
        self.source
            .active
            .store(false, std::sync::atomic::Ordering::Release);
        let (identity, continuation, reset_generation) = self
            .source
            .concrete_state
            .publish_certified_state_retaining_scope(action.guard, prepared, stop, signals)?;
        live_cache.install(&plan, &continuation)?;
        let committed = self.core.pbft.verified_votes().commit_reward_vote_cursor(
            crate::pbft_vote_runtime::RewardVoteCursorCommitRequest {
                cursor,
                reset_generation: reset_generation.context("PRODUCTION_REWARD_RESET_MISSING")?,
            },
        )?;
        ensure!(
            committed.status != crate::pbft_vote_runtime::RewardVoteCursorCommitStatus::Rejected,
            "PRODUCTION_REWARD_CURSOR_REJECTED:{}",
            committed.error_code
        );
        self.core.pbft.install_owner_pillar_updates(
            finalization.pillar_reference,
            finalization.pillar_anchor,
        )?;
        if let Some(successor) = finalization.successor {
            let observed = self.source.concrete_state.observation(&continuation)?;
            ensure!(
                observed.committed == identity
                    && observed.identity == observation.identity
                    && observed.generation == next_generation
                    && observed.pending_marker_rlp.is_empty(),
                "PRODUCTION_SUCCESSOR_OBSERVATION_MISMATCH"
            );
            self.core
                .pbft
                .install_owner_successor(successor, &continuation)?;
            if let Some(selection) = synced {
                self.core.pbft.acknowledge_synced_period(&selection.queue)?;
            }
            self.core.dag_transaction.install_owner_dag_successor(
                dag_successor,
                finalization.sortition,
                &continuation,
            )?;
            let mut predecessor = self.publication_predecessor()?;
            *predecessor = PublicationPredecessor::new(observed);
            predecessor.attach_permit();
            self.source
                .active
                .store(true, std::sync::atomic::Ordering::Release);
        }
        signals.complete();
        Ok(identity)
    }

    fn verify_logical_projection_final_accounts(
        &self,
        action: &BoundApplicationAction<'_>,
        prior: ConcreteStateIdentity,
        concrete: &PreparedConcreteTransition,
        projection: &FinalChainConcreteStateProjection,
    ) -> Result<()> {
        self.with_finalized_state_in_action(action, None, |readers, identity| {
            use rustaxa_types::concrete_state::ConcreteRead;
            ensure!(
                identity == prior,
                "PRODUCTION_LOGICAL_ACCOUNT_PREDECESSOR_MISMATCH"
            );
            for evidence in &projection.accounts {
                let row = match concrete.account_update(evidence.address)? {
                    Some(row) => row,
                    None => readers.account_at(prior, evidence.address)?,
                };
                let matches = match row {
                    ConcreteRead::Present(row) => row.physical_rlp == evidence.raw_account_rlp,
                    ConcreteRead::Absent | ConcreteRead::Tombstone => {
                        evidence.raw_account_rlp.is_empty()
                    }
                };
                ensure!(matches, "PRODUCTION_LOGICAL_ACCOUNT_FINAL_MISMATCH");
            }
            Ok(())
        })?
        .context("PRODUCTION_LOGICAL_ACCOUNT_CHECKPOINT_UNAVAILABLE")
    }

    fn prepare_owner_finalized_nonces(
        &self,
        action: &BoundApplicationAction<'_>,
        prior: ConcreteStateIdentity,
        concrete: &PreparedConcreteTransition,
    ) -> Result<Vec<TransactionServiceAccountNonceFact>> {
        if !concrete.next_identity().period.as_u64().is_multiple_of(100) {
            return Ok(Vec::new());
        }
        let senders = self
            .core
            .dag_transaction
            .transaction_queue_proposable_accounts()?;
        self.with_finalized_state_in_action(action, None, |readers, identity| {
            use rustaxa_types::concrete_state::ConcreteRead;
            ensure!(
                identity == prior,
                "PRODUCTION_FINALIZED_NONCE_PREDECESSOR_MISMATCH"
            );
            senders
                .into_iter()
                .map(|sender| {
                    let row = match concrete.account_update(sender.0)? {
                        Some(row) => row,
                        None => readers.account_at(prior, sender.0)?,
                    };
                    let (account_found, account_nonce) = match row {
                        ConcreteRead::Present(row) => (
                            true,
                            bounded_account_integer(&row.account.nonce.to_bytes())?.to_big_endian(),
                        ),
                        ConcreteRead::Absent | ConcreteRead::Tombstone => (false, [0; 32]),
                    };
                    Ok(TransactionServiceAccountNonceFact {
                        sender: sender.0,
                        account_found,
                        account_nonce,
                    })
                })
                .collect()
        })?
        .context("PRODUCTION_FINALIZED_NONCE_CHECKPOINT_UNAVAILABLE")
    }
}
