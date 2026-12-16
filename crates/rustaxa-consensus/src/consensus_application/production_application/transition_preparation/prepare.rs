//! Acquires native state and vote inputs for unpublished transition execution.

use super::*;

impl BoundConsensusApplication {
    /// Keep the predecessor inputs bound for the duration of the callback.
    /// The callback can prepare state but cannot publish through this capability.
    pub fn with_transition_preparation<R>(
        &self,
        block_rlp: &[u8],
        operation: impl for<'state> FnOnce(
            ApplicationTransitionContext<'state>,
            ConcreteTransitionBuilder<'state>,
            FinalChainPreparedNativeSession,
        ) -> Result<R>,
    ) -> Result<R> {
        self.with_transition_inputs(block_rlp, None, None, operation)
    }

    /// Checks a signed proposal under one protected storage read.
    pub fn with_proposal_transition_preparation(
        &self,
        authority: &ProductionOwnerPublicationAuthority,
        block_rlp: &[u8],
        owner_generation: u64,
        operation: impl for<'state> FnOnce(
            ApplicationTransitionContext<'state>,
            ConcreteTransitionBuilder<'state>,
            FinalChainPreparedNativeSession,
        ) -> Result<PbftExecutionValidation>,
    ) -> Result<Option<ProposalExecutionCheck>> {
        let mut sample = PreparationSample::start();
        let prepared = self.with_transition_inputs(
            block_rlp,
            None,
            Some(owner_generation),
            |context, concrete, native| {
                authority.validate(self)?;
                let request = Arc::new(context.request().clone());
                let inputs = Arc::clone(&context.inputs);
                let observation = context.observation.clone();
                sample.enter(context.request().snapshot().transactions().len());
                let report = operation(context, concrete, native)?;
                let proof = ValidatedPbftExecution::from_report(request, report.clone())?;
                Ok(match report {
                    PbftExecutionValidation::Invalid { .. } => ProposalExecutionCheck::Invalid,
                    PbftExecutionValidation::Unavailable { reason, .. } => {
                        ProposalExecutionCheck::Unavailable(reason)
                    }
                    PbftExecutionValidation::Valid { .. } => {
                        ProposalExecutionCheck::Checked(CheckedProposalExecution {
                            issuer: Arc::clone(&self.source.identity),
                            sources: Box::new(ProposalExecutionSources {
                                inputs,
                                observation,
                            }),
                            execution: proof
                                .context("PRODUCTION_PROPOSAL_EXECUTION_PROOF_MISSING")?,
                            sample: None,
                            sample_completed: AtomicBool::new(false),
                        })
                    }
                })
            },
        );
        sample.complete();
        match prepared {
            Ok(ProposalExecutionCheck::Checked(mut proof)) => {
                if rustaxa_types::validator_signals::metrics_enabled() {
                    proof.sample = Some(sample);
                }
                Ok(Some(ProposalExecutionCheck::Checked(proof)))
            }
            Ok(check) => {
                let outcome = match &check {
                    ProposalExecutionCheck::Invalid => PreparationOutcome::Failed,
                    _ => PreparationOutcome::Unavailable,
                };
                sample.finish_proposal(outcome);
                Ok(Some(check))
            }
            Err(error) if error.is::<ProposalPreparationStale>() => {
                sample.finish_proposal(PreparationOutcome::RejectedBefore);
                Ok(None)
            }
            Err(error) => {
                sample.finish_proposal(PreparationOutcome::Failed);
                Err(error)
            }
        }
    }

    /// Computes with the actual retained current certificate; grants no effects.
    pub fn with_certified_transition_preparation<R>(
        &self,
        block_rlp: &[u8],
        certified_round: u64,
        operation: impl for<'state> FnOnce(
            ApplicationTransitionContext<'state>,
            ConcreteTransitionBuilder<'state>,
            FinalChainPreparedNativeSession,
        ) -> Result<R>,
    ) -> Result<R> {
        self.with_transition_inputs(
            block_rlp,
            Some(CertificateInput::Admitted(certified_round)),
            None,
            operation,
        )
    }

    /// Computes fully checked certificate evidence without granting effects.
    pub fn with_verified_certified_transition_preparation<R>(
        &self,
        block_rlp: &[u8],
        certified_round: u64,
        operation: impl for<'state> FnOnce(
            ApplicationTransitionContext<'state>,
            ConcreteTransitionBuilder<'state>,
            FinalChainPreparedNativeSession,
        ) -> Result<R>,
    ) -> Result<R> {
        self.with_transition_inputs(
            block_rlp,
            Some(CertificateInput::Verified(certified_round)),
            None,
            operation,
        )
    }

    pub fn with_scheduled_certificate_preparation<R>(
        &self,
        selection: &crate::consensus_application_runtime::ScheduledCertificate<'_>,
        operation: impl for<'state> FnOnce(
            ApplicationTransitionContext<'state>,
            ConcreteTransitionBuilder<'state>,
            FinalChainPreparedNativeSession,
        ) -> Result<R>,
    ) -> Result<Option<R>> {
        match self.with_transition_inputs(
            selection.block_rlp,
            Some(CertificateInput::Scheduled(selection)),
            None,
            operation,
        ) {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.is::<ScheduledCertificateStale>() => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Prepares paired state from the exact admitted queue head without consuming it.
    pub fn with_synced_certificate_preparation<R>(
        &self,
        selection: &ScheduledSyncedCertificate,
        operation: impl for<'state> FnOnce(
            ApplicationTransitionContext<'state>,
            ConcreteTransitionBuilder<'state>,
            FinalChainPreparedNativeSession,
        ) -> Result<R>,
    ) -> Result<Option<R>> {
        let period_data = Rlp::new(&selection.queue.period_data_rlp);
        match self.with_transition_inputs(
            period_data.at(0)?.as_raw(),
            Some(CertificateInput::Synced(selection)),
            None,
            operation,
        ) {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.is::<ScheduledCertificateStale>() => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn with_transition_inputs<R>(
        &self,
        block_rlp: &[u8],
        certified_round: Option<CertificateInput<'_>>,
        proposal_generation: Option<u64>,
        operation: impl for<'state> FnOnce(
            ApplicationTransitionContext<'state>,
            ConcreteTransitionBuilder<'state>,
            FinalChainPreparedNativeSession,
        ) -> Result<R>,
    ) -> Result<R> {
        let action = self.source.read()?;
        let _head_reads = self.share_preparation_head(&action)?;
        if proposal_generation.is_some_and(|expected| expected != action.generation) {
            return Err(ProposalPreparationStale.into());
        }
        if let Some(CertificateInput::Scheduled(selection)) = certified_round {
            if selection.owner_generation != action.generation {
                return Err(ScheduledCertificateStale.into());
            }
            let candidate =
                rustaxa_types::pbft::PbftBlockLink::try_from(SignedPbftBlockRlp::new(block_rlp))?;
            if !self.core.pbft.qualify_retained_certified_proposal(
                &self.core.final_chain,
                &self.core.dag_transaction,
                selection.period,
                candidate.block_hash,
                block_rlp,
            )? {
                return Err(ScheduledCertificateStale.into());
            }
        }
        let synced = match certified_round {
            Some(CertificateInput::Synced(selection)) => {
                if selection.owner_generation != action.generation
                    || !self.core.pbft.sync_front_matches(&selection.queue)
                {
                    return Err(ScheduledCertificateStale.into());
                }
                Some(selection)
            }
            _ => None,
        };
        let observation = self.source.concrete_state.observation(&action.guard)?;
        if !self.is_current_concrete_observation(&observation)?
            || read_committed_identity(&self.core.storage)? != observation.committed
        {
            return Err(unavailable("committed state changed"));
        }
        let inputs = Arc::new(capture(self, block_rlp, synced)?);
        let metadata = PbftBlockMetadata::try_from(SignedPbftBlockRlp::new(block_rlp))?;
        let period = FinalChainBlockNumber::new(metadata.period);
        let native = match self.core.final_chain.capture_native_predecessor(
            period,
            NativePredecessorLimits {
                max_retained_source_bytes: NATIVE_SOURCE_LIMIT,
            },
        )? {
            NativePredecessorCapture::Ready(native) => native,
            NativePredecessorCapture::Unavailable(reason) => {
                return Err(unavailable(format!("{reason:?}")));
            }
        };
        if native.committed_identity() != observation.committed
            || native.pairing_identity() != observation.identity
            || native.pairing_storage_genesis()
                != self
                    .core
                    .execution_configuration()
                    .map_err(Clone::clone)?
                    .full_genesis()
                    .0
        {
            return Err(unavailable("native/concrete pairing mismatch"));
        }
        let native_digest = native.source_digest();
        let delayed = native.delayed_identity();
        let (reward_bytes, rewards) = reward_votes(self, block_rlp)?;
        let certificate = certified_round
            .map(|round| retained_certificate_context(self, block_rlp, round))
            .transpose()?;
        let blocks_per_year = certificate
            .as_ref()
            .map_or(self.transition_policy.blocks_per_year, |c| {
                c.blocks_per_year
            });
        let system_policy_digest = match &certificate {
            None => self.transition_policy.digest(),
            Some(cert) => {
                let mut bound = RlpStream::new_list(3);
                bound
                    .append(&b"rustaxa-certified-system-policy".as_slice())
                    .append(&self.transition_policy.digest().as_slice())
                    .append(&cert.encoded);
                digest(&bound.out())
            }
        };

        let context = PbftExecutionContext::new(PbftExecutionContextFacts {
            schedule: self.source.schedule.clone(),
            period,
            previous_pbft_hash: rustaxa_types::pbft::PbftBlockLink::try_from(
                SignedPbftBlockRlp::new(block_rlp),
            )?
            .prev_block_hash
            .0,
            prior: observation.committed,
            native_prior_digest: native_digest,
            delayed,
            concrete_provenance_digest: digest(&observation.provenance_rlp),
            concrete_generation: observation.generation,
            owner_generation: action.generation,
            state_api_epoch: self.transition_policy.epoch,
            instruction_phase: self
                .core
                .final_chain
                .pbft_execution_instruction_phase(period),
            cornus: self.core.final_chain.pbft_execution_cornus(period),
            author: metadata.author.0,
            timestamp: metadata.timestamp,
            gas_limit: self
                .core
                .final_chain
                .pbft_execution_block_gas_limit()
                .as_u64(),
            system_policy_digest,
        })?;
        let previous = if synced.is_none() {
            self.previous_transactions.load()
        } else {
            None
        };
        let snapshot = inputs
            .as_ref()
            .clone()
            .into_snapshot_with_sources(
                &context,
                reward_bytes.clone(),
                limits(),
                crate::pbft_execution_validation::SignedSources {
                    previous: previous.as_ref(),
                    admitted: synced
                        .is_none()
                        .then_some(&self.core.ingress.admitted_transactions),
                },
            )
            .map_err(|error| {
                if synced.is_some() && !matches!(error, PbftExecutionInputError::LocalLimit) {
                    anyhow::Error::new(SyncedCertificateRejected(error.to_string()))
                } else {
                    error.into()
                }
            })?;
        let request = PbftExecutionRequest::new(Arc::new(snapshot), context)?;
        drop(previous);
        let verified = if synced.is_none() {
            crate::pbft_execution_validation::VerifiedBatch::from_request(&request)
        } else {
            None
        };
        let policy = &self.transition_policy;
        ensure!(policy.interval != 0, "PRODUCTION_PILLAR_INTERVAL_ZERO");
        let selected = period
            .as_u64()
            .checked_add(policy.delay)
            .context("PRODUCTION_PILLAR_PERIOD_OVERFLOW")?;
        let pillar =
            selected >= policy.ficus.max(policy.interval) && selected % policy.interval == 0;
        let bridge_has_code = if pillar {
            self.with_finalized_state_in_action(&action, Some(observation.committed.period.as_u64()), |readers, identity| {
                Ok(matches!(readers.account_at(identity, policy.bridge)?,
                    rustaxa_types::concrete_state::ConcreteRead::Present(row) if row.account.code_size != 0))
            })?.context("PRODUCTION_BRIDGE_CHECKPOINT_UNAVAILABLE")?
        } else {
            false
        };
        let bridge_simulation = if bridge_has_code {
            Some(self.core.final_chain.begin_checkpoint_simulation(
                observation.committed.period,
                |at| {
                    self.with_finalized_state_in_action(
                        &action,
                        Some(at.as_u64()),
                        |readers, identity| {
                            Ok(matches!(
                                readers.account_at(
                                    identity,
                                    crate::final_chain::SLASHING_CONTRACT_ADDRESS
                                )?,
                                rustaxa_types::concrete_state::ConcreteRead::Present(_)
                            ))
                        },
                    )
                    .and_then(|found| {
                        found.context("PRODUCTION_BRIDGE_SLASHING_CHECKPOINT_UNAVAILABLE")
                    })
                    .map_err(|error| {
                        crate::native_session::FinalChainNativeSessionError::Domain(
                            error.to_string(),
                        )
                    })
                },
            )?)
        } else {
            None
        };
        let result = self.source.concrete_state.with_preparation(
            &action.guard,
            &observation,
            period,
            delayed,
            |builder, readers| {
                let native = native.into_owned_transition(
                    &self.core.final_chain,
                    request.digest(),
                    self.transition_policy.epoch,
                    observation
                        .generation
                        .checked_add(1)
                        .context("PRODUCTION_GENERATION_OVERFLOW")?,
                    Arc::clone(&readers),
                )?;
                operation(
                    ApplicationTransitionContext {
                        application: self,
                        request,
                        inputs: Arc::clone(&inputs),
                        observation: observation.clone(),
                        reward_votes: rewards,
                        blocks_per_year,
                        scheduler_selected: matches!(
                            certified_round,
                            Some(CertificateInput::Scheduled(_) | CertificateInput::Synced(_))
                        ),
                        synced: synced.cloned(),
                        bridge_simulation,
                        readers,
                        verified_certificate_context: certificate
                            .as_ref()
                            .filter(|certificate| certificate.qualification.is_some())
                            .map(|certificate| certificate.encoded.clone()),
                    },
                    builder,
                    native,
                )
            },
        );
        action.validate(self)?;
        if capture(self, block_rlp, synced)? != *inputs
            || reward_votes(self, block_rlp)?.0 != reward_bytes
        {
            return Err(unavailable("ordered input source changed"));
        }
        let after = match self.core.final_chain.capture_native_predecessor(
            period,
            NativePredecessorLimits {
                max_retained_source_bytes: NATIVE_SOURCE_LIMIT,
            },
        )? {
            NativePredecessorCapture::Ready(native) => native,
            NativePredecessorCapture::Unavailable(reason) => {
                return Err(unavailable(format!("{reason:?}")));
            }
        };
        if after.source_digest() != native_digest {
            return Err(unavailable("native source changed"));
        }
        let after_certificate = certified_round
            .map(|round| retained_certificate_context(self, block_rlp, round))
            .transpose()?;
        if after_certificate != certificate {
            return Err(unavailable("certified reward source changed"));
        }
        if synced.is_none() && result.is_ok() {
            self.previous_transactions.replace(verified);
        }
        result
    }
}
