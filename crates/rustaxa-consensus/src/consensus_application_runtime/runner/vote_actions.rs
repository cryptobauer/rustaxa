//! Broadcasts scheduled vote batches and applies historical PBFT state votes.

use super::*;

impl ConsensusApplicationRuntime {
    pub(super) fn maybe_broadcast_action<P, S, T, E, O>(
        &self,
        generation: u64,
        tick_id: u64,
        timing: ConsensusTimingOrigins,
        services: &ConsensusRuntimeServices<'_>,
        process: &P,
        ports: &FinalizationPorts<'_, S, T, E, O>,
    ) -> Result<PbftManagerRuntimeActionResultCode>
    where
        P: ConsensusProcessPort,
        T: ConsensusTransportPort,
        E: ConsensusExecutionPort,
    {
        let pbft = services.pbft;
        let (live, batch, owner_generation) = {
            let operation = self.composition.callback()?;
            let live = pbft.manager_snapshot();
            let now = process.now_millis();
            let batch = select_maybe_broadcast_votes(
                pbft,
                MaybeBroadcastVotesInput {
                    action_id: MaybeBroadcastVotesActionId(tick_id),
                    period: live.period,
                    round: live.round,
                    round_elapsed_ms: timing.round_elapsed_ms(now),
                    period_elapsed_ms: timing.period_elapsed_ms(now),
                    current_round_lambda_ms: live.current_round_lambda_ms,
                    broadcast_lambda_threshold: 20,
                    rebroadcast_lambda_threshold: 60,
                    counters: VoteBroadcastCounters {
                        broadcast_votes: live.broadcast_votes_counter,
                        rebroadcast_votes: live.rebroadcast_votes_counter,
                        broadcast_reward_votes: live.broadcast_reward_votes_counter,
                        rebroadcast_reward_votes: live.rebroadcast_reward_votes_counter,
                    },
                },
            )?;
            (live, batch, operation.generation())
        };
        if let Some(mut batch) = batch {
            if services.final_chain.uses_imported_concrete_state() {
                let generation =
                    owner_generation.context("Imported gossip requires an application owner")?;
                let mut checked = Vec::with_capacity(batch.requests.len());
                for request in batch.requests {
                    if let ConsensusVoteTransportRequest::Vote {
                        canonical_vote_rlp,
                        proposed_block_rlp,
                        ..
                    } = &request
                    {
                        let vote = inspect_canonical_pbft_vote(canonical_vote_rlp)?;
                        if !vote.block_hash.is_zero() {
                            let Some(block) = proposed_block_rlp else {
                                continue;
                            };
                            let link = rustaxa_types::pbft::PbftBlockLink::try_from(
                                rustaxa_types::codec::rlp::pbft::SignedPbftBlockRlp::new(block),
                            )?;
                            if link.block_hash != vote.block_hash || link.period != vote.period {
                                continue;
                            }
                            match ports.evm.check_proposal_transactions(block, generation)? {
                                None => {
                                    return Ok(PbftManagerRuntimeActionResultCode::StateActionDone);
                                }
                                Some(ProposalExecutionCheck::Checked(_)) => {}
                                Some(
                                    ProposalExecutionCheck::Invalid
                                    | ProposalExecutionCheck::Unavailable(_),
                                ) => continue,
                            }
                        }
                    }
                    checked.push(request);
                }
                batch.requests = checked;
            }
            let commit = self.dispatch_scheduled_gossip(
                generation,
                &batch,
                ports.transport,
                pbft,
                owner_generation,
            )?;
            if let Some(commit) = commit {
                {
                    let _operation = self.composition.mutation()?;
                    pbft.apply_broadcast_counters_if_epoch(
                        live.period,
                        live.round,
                        commit.counters.broadcast_votes,
                        commit.counters.rebroadcast_votes,
                        commit.counters.broadcast_reward_votes,
                        commit.counters.rebroadcast_reward_votes,
                    )
                };
            }
        }

        Ok(PbftManagerRuntimeActionResultCode::StateActionDone)
    }

    pub(super) fn run_historical_state_vote<P, S, T, E, O>(
        &self,
        generation: u64,
        timing: ConsensusTimingOrigins,
        services: &ConsensusRuntimeServices<'_>,
        process: &P,
        ports: &FinalizationPorts<'_, S, T, E, O>,
    ) -> Result<(bool, bool)>
    where
        P: ConsensusProcessPort,
        S: ConsensusSigningPort,
        T: ConsensusTransportPort,
        E: ConsensusExecutionPort,
        O: ConsensusObserverPort,
    {
        let &ConsensusRuntimeServices {
            pbft,
            dag: dag_transaction,
            final_chain,
        } = services;
        let &FinalizationPorts {
            signer, transport, ..
        } = ports;
        self.composition
            .require_execution_plan("state vote composition")?;
        let batch = compose_consensus_state_action(
            pbft,
            final_chain,
            dag_transaction,
            timing.state_action_timing({
                let _operation = self.composition.callback()?;
                process.now_millis()
            }),
        )?;
        let go_finish_state = batch.go_finish_state;
        let loop_back_finish_state = batch.loop_back_finish_state;
        for task in batch.votes {
            for identity in &self.signing_identities {
                let vrf = prepare_pbft_vote_vrf(PbftVoteGenerationPublicInput {
                    wallet_index: identity.wallet_index,
                    block_hash: task.block_hash,
                    vote_type: task.vote_type,
                    period: task.period,
                    round: task.round,
                    step: task.step,
                    voter: ethereum_types::H160(identity.address),
                    voter_public_key: identity.node_public_key,
                    vrf_public_key: identity.vrf_public_key,
                })?;
                let proof = self.prove_vrf(
                    generation,
                    identity.wallet_index,
                    vrf.message().to_vec(),
                    signer,
                )?;
                let Some(signing) = {
                    self.composition
                        .require_execution_plan("prepare_state_vote_signing")?;
                    let _operation = self.composition.mutation()?;
                    pbft.prepare_state_vote_signing(final_chain, vrf, proof)
                }?
                else {
                    continue;
                };
                let signature = self.sign_digest(
                    generation,
                    identity.wallet_index,
                    signing.signing_hash().0,
                    signer,
                )?;
                let generated = complete_pbft_vote_signing(signing, signature)?;
                let mut resolved_submitters = None;
                let admission = {
                    self.composition
                        .require_execution_plan("admit_state_vote_with_slashing_resolver")?;
                    let _operation = self.composition.mutation()?;
                    pbft.admit_state_vote_with_slashing_resolver(
                        final_chain,
                        &task,
                        &generated,
                        || {
                            let submitters = self.slashing_submitters(final_chain)?;
                            resolved_submitters = Some(submitters.clone());
                            Ok(submitters)
                        },
                    )
                }?;
                ensure!(
                    admission.transaction.transition_published,
                    "CONSENSUS_STATE_VOTE_ADMISSION_NOT_PUBLISHED: {}",
                    admission.transaction.persistence_error_code
                );
                if let Some(effect) = admission.slashing_transaction_effect.as_ref() {
                    let submitters = resolved_submitters.as_deref().ok_or_else(|| {
                        anyhow::anyhow!("CONSENSUS_RUNTIME_SLASHING_SUBMITTERS_MISSING")
                    })?;
                    self.execute_slashing_effect(
                        generation,
                        effect,
                        ConsensusRuntimeServices {
                            pbft,
                            dag: dag_transaction,
                            final_chain,
                        },
                        SlashingPorts {
                            process,
                            signer,
                            transport,
                        },
                        submitters,
                    )?;
                }
                if admission.validation.accepted {
                    // The admitted vote is durable. Transport rejection is retained
                    // as a typed report and periodic own-vote broadcast retries it.
                    let _report = self.gossip_vote(
                        generation,
                        generated.vote_rlp,
                        task.proposed_block_rlp.clone(),
                        false,
                        transport,
                    )?;
                }
            }
            {
                self.composition
                    .require_execution_plan("commit_state_vote_task")?;
                let _operation = self.composition.mutation()?;
                pbft.commit_state_vote_task(&task)
            }?;
        }

        Ok((go_finish_state, loop_back_finish_state))
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "The soft vote belongs to the current run and cannot outlive its ports."
    )]
    pub(super) fn run_production_state_action<S, T, E, O>(
        &self,
        action: PbftManagerRuntimeAction,
        generation: u64,
        action_generation: u64,
        timing: ConsensusStateActionRequest,
        services: ConsensusRuntimeServices<'_>,
        ports: &FinalizationPorts<'_, S, T, E, O>,
        soft_vote: &mut state_votes::VoteExecution,
    ) -> Result<Option<(bool, bool)>>
    where
        S: ConsensusSigningPort,
        T: ConsensusTransportPort,
        E: ConsensusExecutionPort,
    {
        let &FinalizationPorts {
            signer,
            transport,
            evm,
            ..
        } = ports;
        let state = match action {
            PbftManagerRuntimeAction::RunFilter => PbftManagerRuntimeStateCode::Filter,
            PbftManagerRuntimeAction::RunCertify => PbftManagerRuntimeStateCode::Certify,
            PbftManagerRuntimeAction::RunFirstFinish => PbftManagerRuntimeStateCode::Finish,
            PbftManagerRuntimeAction::RunSecondFinish => PbftManagerRuntimeStateCode::FinishPolling,
            _ => unreachable!(),
        };
        self.run_bound_state_vote(
            generation,
            action_generation,
            state,
            timing,
            services,
            signer,
            transport,
            evm,
            soft_vote,
        )
    }
}
