//! Broadcasts scheduled vote batches and applies historical PBFT state votes.

use super::*;

impl ConsensusApplicationRuntime {
    pub(super) fn maybe_broadcast_action<P: ConsensusProcessPort, T: ConsensusTransportPort>(
        &self,
        generation: u64,
        tick_id: u64,
        timing: ConsensusTimingOrigins,
        pbft: &PbftService,
        process: &P,
        transport: &T,
    ) -> Result<PbftManagerRuntimeActionResultCode> {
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
        if let Some(batch) = batch {
            let commit = self.dispatch_scheduled_gossip(
                generation,
                &batch,
                transport,
                owner_generation.map(|owner| (owner, pbft)),
            )?;
            if let Some(commit) = commit {
                {
                    let __scope_arg_0_5 = commit.counters.rebroadcast_reward_votes;
                    let __scope_arg_0_4 = commit.counters.broadcast_reward_votes;
                    let __scope_arg_0_3 = commit.counters.rebroadcast_votes;
                    let __scope_arg_0_2 = commit.counters.broadcast_votes;
                    let __scope_arg_0_1 = live.round;
                    let __scope_arg_0_0 = live.period;
                    let _operation = self.composition.mutation()?;
                    pbft.apply_broadcast_counters_if_epoch(
                        __scope_arg_0_0,
                        __scope_arg_0_1,
                        __scope_arg_0_2,
                        __scope_arg_0_3,
                        __scope_arg_0_4,
                        __scope_arg_0_5,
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
                    let __scope_arg_0_2 = proof;
                    let __scope_arg_0_1 = vrf;
                    let __scope_arg_0_0 = final_chain;
                    let _operation = self.composition.mutation()?;
                    pbft.prepare_state_vote_signing(
                        __scope_arg_0_0,
                        __scope_arg_0_1,
                        __scope_arg_0_2,
                    )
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
                let resolved_submitters = RefCell::new(None);
                let admission = {
                    self.composition
                        .require_execution_plan("admit_state_vote_with_slashing_resolver")?;
                    let __scope_arg_0_2 = &generated;
                    let __scope_arg_0_1 = &task;
                    let __scope_arg_0_0 = final_chain;
                    let _operation = self.composition.mutation()?;
                    pbft.admit_state_vote_with_slashing_resolver(
                        __scope_arg_0_0,
                        __scope_arg_0_1,
                        __scope_arg_0_2,
                        || {
                            let submitters = self.slashing_submitters(final_chain)?;
                            resolved_submitters.replace(Some(submitters.clone()));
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
                    let submitters = resolved_submitters.borrow();
                    let submitters = submitters.as_deref().ok_or_else(|| {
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
                let __scope_arg_0_0 = &task;
                let _operation = self.composition.mutation()?;
                pbft.commit_state_vote_task(__scope_arg_0_0)
            }?;
        }

        Ok((go_finish_state, loop_back_finish_state))
    }

    pub(super) fn run_production_state_action<S, T, E, O>(
        &self,
        action: PbftManagerRuntimeAction,
        generation: u64,
        action_generation: u64,
        timing: ConsensusStateActionRequest,
        services: ConsensusRuntimeServices<'_>,
        ports: &FinalizationPorts<'_, S, T, E, O>,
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
        )
    }
}
