//! Runs consensus ticks and correlates each effect with its manager session.

use super::*;

mod certificates;
mod session;
mod startup;
mod timing;
mod value_proposal;
mod vote_actions;
mod wait;

use session::RuntimeSessionGuard;
pub(super) use timing::ConsensusTimingOrigins;

enum RuntimeActionFlow {
    Report(PbftManagerRuntimeActionResultCode),
    Restart,
    Exit(ConsensusRunExit),
}

impl ConsensusApplicationRuntime {
    pub(super) fn run_inner<P, S, T, E, O>(
        &self,
        services: ConsensusRuntimeServices<'_>,
        process: &P,
        signer: &S,
        transport: &T,
        evm: &E,
        observer: &O,
    ) -> Result<ConsensusRunExit>
    where
        P: ConsensusProcessPort,
        S: ConsensusSigningPort,
        T: ConsensusTransportPort,
        E: ConsensusExecutionPort,
        O: ConsensusObserverPort,
    {
        let ConsensusRuntimeServices {
            pbft,
            dag: dag_transaction,
            final_chain,
        } = services;

        let generation = self.begin_run()?;
        struct RunningGuard<'a>(&'a AtomicBool, &'a ApplicationComposition);
        impl Drop for RunningGuard<'_> {
            fn drop(&mut self) {
                if let Ok(_operation) = self.1.mutation() {
                    self.0.store(false, Ordering::Release);
                }
            }
        }
        let _guard = RunningGuard(&self.running, &self.composition);

        let ports = FinalizationPorts {
            signer,
            transport,
            evm,
            observer,
        };
        if !self.prepare_runtime_startup(generation, &services, process, &ports)? {
            return Ok(ConsensusRunExit {
                generation,
                reason: ConsensusRunReason::Stopped,
            });
        }
        let production = matches!(self.composition, ApplicationComposition::Production(_));
        if production {
            self.recover_owned_pillar_anchor(generation, pbft, final_chain, evm)?;
        }
        let mut announced_pillar = None;
        let mut rejected_certificate = None;
        let mut pillar_vote_retry = certificates::PillarVoteRetry::default();
        let mut tick_id = 0u64;
        let mut timing = ConsensusTimingOrigins::new({
            let _operation = self.composition.callback()?;
            process.now_millis()
        });
        'ticks: loop {
            if {
                let __scope_arg_0_0 = generation;
                let _operation = self.composition.callback()?;
                process.stop_requested(__scope_arg_0_0)
            } {
                return Ok(ConsensusRunExit {
                    generation,
                    reason: ConsensusRunReason::Stopped,
                });
            }
            if production {
                self.dispatch_owned_pillar_votes(
                    generation,
                    pbft,
                    final_chain,
                    signer,
                    transport,
                    &mut announced_pillar,
                )?;
            }
            for (wallet_index, proposer) in self.dag_proposers.iter().cloned().enumerate() {
                self.drive_dag_proposer(
                    generation,
                    wallet_index as u64,
                    proposer,
                    dag_transaction,
                    pbft,
                    final_chain,
                    process,
                    signer,
                    transport,
                    evm,
                    observer,
                )?;
            }
            tick_id = tick_id
                .checked_add(1)
                .ok_or_else(|| anyhow::anyhow!("CONSENSUS_RUNTIME_TICK_EXHAUSTED"))?;
            let (now_ms, transport_status, observed_generation) = {
                let operation = self.composition.callback()?;
                (
                    process.now_millis(),
                    transport.transport_status(),
                    operation.generation(),
                )
            };
            let tick_scope = self.composition.mutation()?;
            if !tick_scope.follows(observed_generation) {
                continue 'ticks;
            }
            let snapshot = pbft.manager_snapshot();
            timing.observe(snapshot.period, snapshot.round, now_ms);
            let network_sync_status = pbft.network_service().pbft_sync_status(now_ms)?;
            let addresses: Vec<_> = self
                .signing_identities
                .iter()
                .map(|id| id.address)
                .collect();
            let has_eligible_wallet = {
                let __scope_arg_0_1 = &addresses;
                let __scope_arg_0_0 = snapshot.period;
                let _operation = self.composition.mutation()?;
                final_chain.pbft_dpos_eligible_wallet_vote_counts(__scope_arg_0_0, __scope_arg_0_1)
            }?
            .is_some_and(|votes| votes.into_iter().any(|vote| vote.vote_count > 0));
            let session_identity = {
                let __scope_arg_0_0 = PbftManagerRuntimeTickFact {
                    tick_id,
                    state: snapshot.state,
                    period: snapshot.period,
                    round: snapshot.round,
                    step: snapshot.step,
                    network_available: transport_status.available,
                    network_pbft_syncing: network_sync_status.active,
                    has_eligible_wallet,
                    polling_interval_ms: self.polling_interval_ms,
                };
                let _operation = self.composition.mutation()?;
                pbft.begin_owned_runtime_session(__scope_arg_0_0)
            }?;
            let session = RuntimeSessionGuard {
                pbft,
                composition: &self.composition,
                identity: session_identity,
                discarded: Cell::new(false),
            };
            let mut session_generation = tick_scope.generation();
            drop(tick_scope);
            loop {
                let action_now_ms = {
                    let _callback = self.composition.callback()?;
                    process.now_millis()
                };
                let mut action_scope = Some(self.composition.mutation()?);
                if !action_scope
                    .as_ref()
                    .expect("action scope")
                    .follows(session_generation)
                {
                    session.discard()?;
                    continue 'ticks;
                }
                let action_generation = action_scope.as_ref().expect("action scope").generation();
                let step = {
                    let _operation = self.composition.mutation()?;
                    pbft.owned_runtime_session_next(&session.identity)
                }?;
                if step.complete || step.status == PbftManagerRuntimeStatus::Complete {
                    break;
                }
                ensure!(
                    step.status == PbftManagerRuntimeStatus::Active,
                    "CONSENSUS_RUNTIME_SESSION_REJECTED: {}",
                    step.error_code
                );
                let action = step
                    .action
                    .ok_or_else(|| anyhow::anyhow!("CONSENSUS_RUNTIME_ACTION_MISSING"))?;
                if !matches!(
                    action,
                    PbftManagerRuntimeAction::SleepIneligiblePollingInterval
                        | PbftManagerRuntimeAction::SleepUntilNextStep
                        | PbftManagerRuntimeAction::DelayCertifyPoll
                        | PbftManagerRuntimeAction::DelayFinishPoll
                ) && !(matches!(self.composition, ApplicationComposition::Production(_))
                    && matches!(
                        action,
                        PbftManagerRuntimeAction::ProcessSyncedPbftBlocks
                            | PbftManagerRuntimeAction::TryPushCertVotesBlock
                    ))
                {
                    drop(action_scope.take());
                }
                let mut waited_generation = None;
                let mut has_new_round = false;
                let mut new_round = 0;
                let mut go_finish_state = false;
                let mut loop_back_finish_state = false;
                let result = match action {
                    PbftManagerRuntimeAction::SleepIneligiblePollingInterval
                    | PbftManagerRuntimeAction::SleepUntilNextStep
                    | PbftManagerRuntimeAction::DelayCertifyPoll
                    | PbftManagerRuntimeAction::DelayFinishPoll => {
                        match self.wait_for_runtime_action(
                            action,
                            generation,
                            step.sleep_ms,
                            timing,
                            action_now_ms,
                            action_generation,
                            &mut action_scope,
                            pbft,
                            process,
                        )? {
                            RuntimeWaitOutcome::Elapsed(epoch) => waited_generation = Some(epoch),
                            RuntimeWaitOutcome::Stopped => {
                                session.discard()?;
                                return Ok(ConsensusRunExit {
                                    generation,
                                    reason: ConsensusRunReason::Stopped,
                                });
                            }
                            RuntimeWaitOutcome::StaleWork => {
                                session.discard()?;
                                continue 'ticks;
                            }
                        }
                        PbftManagerRuntimeActionResultCode::SleepApplied
                    }
                    PbftManagerRuntimeAction::TryAdvanceRound => {
                        if let PbftRoundAdvanceActionOutcome::AdvanceTo(outcome) = {
                            let _operation = self.composition.mutation()?;
                            pbft.try_advance_round()
                        }? {
                            has_new_round = true;
                            new_round = outcome.new_round;
                        }
                        PbftManagerRuntimeActionResultCode::NoProgressContinue
                    }

                    PbftManagerRuntimeAction::MaybeBroadcastVotes => self.maybe_broadcast_action(
                        generation, tick_id, timing, pbft, process, transport,
                    )?,
                    PbftManagerRuntimeAction::TryPushCertVotesBlock => {
                        match self.run_certified_block(
                            generation,
                            &session,
                            &mut action_scope,
                            &mut rejected_certificate,
                            &mut pillar_vote_retry,
                            action_now_ms,
                            &services,
                            &ports,
                        )? {
                            RuntimeActionFlow::Report(result) => result,
                            RuntimeActionFlow::Restart => continue 'ticks,
                            RuntimeActionFlow::Exit(exit) => return Ok(exit),
                        }
                    }
                    PbftManagerRuntimeAction::ResetConsensus
                    | PbftManagerRuntimeAction::TransitionToFilter
                    | PbftManagerRuntimeAction::TransitionToCertify
                    | PbftManagerRuntimeAction::TransitionToFinish
                    | PbftManagerRuntimeAction::TransitionToFinishPolling
                    | PbftManagerRuntimeAction::LoopBackFinish => {
                        let outcome = match action {
                            PbftManagerRuntimeAction::ResetConsensus => {
                                ensure!(
                                    step.has_target_round && step.target_round > 0,
                                    "CONSENSUS_RUNTIME_RESET_TARGET_MISSING"
                                );
                                {
                                    let __scope_arg_0_0 = step.target_round;
                                    let _operation = self.composition.mutation()?;
                                    pbft.reset_consensus(__scope_arg_0_0)
                                }?
                            }
                            PbftManagerRuntimeAction::TransitionToFilter => {
                                let _operation = self.composition.mutation()?;
                                pbft.transition_to_filter()
                            }?,
                            PbftManagerRuntimeAction::TransitionToCertify => {
                                let _operation = self.composition.mutation()?;
                                pbft.transition_to_certify()
                            }?,
                            PbftManagerRuntimeAction::TransitionToFinish => {
                                let _operation = self.composition.mutation()?;
                                pbft.transition_to_finish()
                            }?,
                            PbftManagerRuntimeAction::TransitionToFinishPolling => {
                                let _operation = self.composition.mutation()?;
                                pbft.transition_to_finish_polling()
                            }?,
                            PbftManagerRuntimeAction::LoopBackFinish => {
                                let _operation = self.composition.mutation()?;
                                pbft.loop_back_finish()
                            }?,
                            _ => unreachable!(),
                        };
                        ensure!(
                            outcome.status == PbftLifecycleActionStatus::Applied,
                            "CONSENSUS_RUNTIME_LIFECYCLE_REJECTED: {}",
                            outcome.error_code
                        );
                        if action == PbftManagerRuntimeAction::TransitionToFinishPolling {
                            timing.finish_poll_started_ms = action_now_ms;
                        }
                        PbftManagerRuntimeActionResultCode::TransitionApplied
                    }

                    PbftManagerRuntimeAction::RunValueProposal => {
                        match self
                            .run_value_proposal(generation, &session, &services, process, &ports)?
                        {
                            RuntimeActionFlow::Report(result) => result,
                            RuntimeActionFlow::Restart => continue 'ticks,
                            RuntimeActionFlow::Exit(exit) => return Ok(exit),
                        }
                    }
                    PbftManagerRuntimeAction::RunFilter
                    | PbftManagerRuntimeAction::RunCertify
                    | PbftManagerRuntimeAction::RunFirstFinish
                    | PbftManagerRuntimeAction::RunSecondFinish
                        if action_generation.is_some() =>
                    {
                        let Some((go_finish, loop_back)) = self.run_production_state_action(
                            action,
                            generation,
                            action_generation.expect("production action generation"),
                            timing.state_action_timing(action_now_ms),
                            ConsensusRuntimeServices {
                                pbft,
                                dag: dag_transaction,
                                final_chain,
                            },
                            &ports,
                        )?
                        else {
                            session.discard()?;
                            continue 'ticks;
                        };
                        go_finish_state = go_finish;
                        loop_back_finish_state = loop_back;
                        PbftManagerRuntimeActionResultCode::StateActionDone
                    }

                    PbftManagerRuntimeAction::RunFilter
                    | PbftManagerRuntimeAction::RunCertify
                    | PbftManagerRuntimeAction::RunFirstFinish
                    | PbftManagerRuntimeAction::RunSecondFinish => {
                        (go_finish_state, loop_back_finish_state) = self
                            .run_historical_state_vote(
                                generation, timing, &services, process, &ports,
                            )?;
                        PbftManagerRuntimeActionResultCode::StateActionDone
                    }
                    PbftManagerRuntimeAction::ProcessSyncedPbftBlocks => {
                        match self.run_synced_blocks(
                            generation,
                            &session,
                            &mut action_scope,
                            &services,
                            process,
                            &ports,
                        )? {
                            RuntimeActionFlow::Report(result) => result,
                            RuntimeActionFlow::Restart => continue 'ticks,
                            RuntimeActionFlow::Exit(exit) => return Ok(exit),
                        }
                    }
                    PbftManagerRuntimeAction::Unknown => {
                        bail!("CONSENSUS_RUNTIME_UNKNOWN_ACTION: {action:?}")
                    }
                };
                let reported = {
                    let __scope_arg_0_0 = PbftManagerRuntimeActionReport {
                        cursor: step.cursor,
                        action,
                        success: true,
                        result,
                        go_finish_state,
                        loop_back_finish_state,
                        has_eligible_wallet,
                        has_new_round,
                        new_round,
                        error_code: String::new(),
                    };
                    let _operation = self.composition.mutation()?;
                    if waited_generation.is_some_and(|previous| !_operation.follows(previous)) {
                        session.discard()?;
                        continue 'ticks;
                    }
                    session_generation = _operation.generation();
                    pbft.report_owned_runtime_session(&session.identity, __scope_arg_0_0)
                }?;
                ensure!(
                    reported.status == PbftManagerRuntimeStatus::Active
                        || reported.status == PbftManagerRuntimeStatus::Complete,
                    "CONSENSUS_RUNTIME_REPORT_REJECTED: {}",
                    reported.error_code
                );
            }
        }
    }
}
