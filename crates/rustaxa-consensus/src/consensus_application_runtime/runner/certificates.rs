//! Dispatches scheduled certificate publication and synced PBFT period processing.

use super::*;
use crate::consensus_state_actions::observe_cert_stage;
use rustaxa_types::validator_signals::consensus::CertStageInFlight;

/// Limits repeat requests for the same anchor while normal PBFT actions continue.
#[derive(Default)]
pub(super) struct PillarVoteRetry {
    last: Option<(u64, [u8; 32], u64)>,
}

impl PillarVoteRetry {
    fn due(&mut self, period: u64, hash: [u8; 32], now_ms: u64) -> bool {
        if self.last.is_some_and(|(last_period, last_hash, deadline)| {
            last_period == period && last_hash == hash && now_ms < deadline
        }) {
            return false;
        }
        self.last = Some((period, hash, now_ms.saturating_add(1_000)));
        true
    }
}

impl ConsensusApplicationRuntime {
    #[allow(
        clippy::too_many_arguments,
        reason = "Certified block processing uses independent runtime and publication ports."
    )]
    pub(super) fn run_certified_block<S, T, E, O>(
        &self,
        generation: u64,
        session: &RuntimeSessionGuard<'_>,
        action_scope: &mut Option<ApplicationOperationScope<'_>>,
        rejected_certificate: &mut Option<(u64, u64, ethereum_types::H256)>,
        retry: &mut PillarVoteRetry,
        now_ms: u64,
        services: &ConsensusRuntimeServices<'_>,
        ports: &FinalizationPorts<'_, S, T, E, O>,
    ) -> Result<RuntimeActionFlow>
    where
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
            signer,
            transport,
            evm,
            observer,
        } = ports;
        let live = pbft.manager_snapshot();
        let certified = {
            let _operation = self.composition.mutation()?;
            pbft.verified_votes_get_two_t_plus_one_voted_block_payloads(
                live.period,
                live.round,
                TwoTPlusOneVotedBlockType::CertVotedBlock,
            )
        }?;
        let result = match certified {
            None => PbftManagerRuntimeActionResultCode::NoProgressContinue,
            Some(certified)
                if *rejected_certificate
                    == Some((live.period, live.round, certified.block_hash)) =>
            {
                PbftManagerRuntimeActionResultCode::NoProgressContinue
            }
            Some(certified) => {
                let proposed = {
                    let _operation = self.composition.mutation()?;
                    pbft.proposed_block(live.period, certified.block_hash)
                };
                match proposed {
                    None => PbftManagerRuntimeActionResultCode::NoProgressContinue,
                    Some(proposed) if action_scope.is_some() => {
                        use crate::pbft_application_finalization::{
                            CertifiedPillarVotes, certified_pillar_votes,
                        };
                        if pbft.pillar_votes_required_for_period(live.period)
                            && let CertifiedPillarVotes::Missing { period, hash } =
                                certified_pillar_votes(
                                    pbft,
                                    &rlp::Rlp::new(&proposed.block_rlp),
                                    live.period,
                                )?
                        {
                            if retry.due(period, hash, now_ms) {
                                let effect_id = self.next_effect_in_scope(generation)?;
                                session.discard()?;
                                drop(action_scope.take());
                                let report =
                                    transport.request_pillar_votes(&RequestPillarVotes {
                                        effect_id,
                                        period,
                                        hash,
                                    })?;
                                self.validate_report(effect_id, report.effect_id)?;
                                return Ok(RuntimeActionFlow::Restart);
                            }
                            return Ok(RuntimeActionFlow::Report(
                                PbftManagerRuntimeActionResultCode::NoProgressContinue,
                            ));
                        }
                        let owner_generation = action_scope
                            .as_ref()
                            .and_then(|scope| scope.generation())
                            .context("PRODUCTION_CERTIFICATE_SCOPE_REQUIRED")?;
                        session.discard()?;
                        drop(action_scope.take());
                        observe_cert_stage(
                            4,
                            "certificate_selected",
                            live.period,
                            live.round,
                            live.step,
                            certified.block_hash,
                        );
                        let publication = CertStageInFlight::start(1, live.period);
                        let result = evm.publish_scheduled_certificate(ScheduledCertificate {
                            period: live.period,
                            round: live.round,
                            block_rlp: &proposed.block_rlp,
                            votes: &certified.votes,
                            owner_generation,
                        });
                        drop(publication);
                        let published = match result {
                            Ok(value) => value,
                            Err(error) if error.is::<ScheduledCertificateRejected>() => {
                                *rejected_certificate =
                                    Some((live.period, live.round, certified.block_hash));
                                return Ok(RuntimeActionFlow::Restart);
                            }
                            Err(error) => return Err(error),
                        };
                        if published {
                            observe_cert_stage(
                                5,
                                "published",
                                live.period,
                                live.round,
                                live.step,
                                certified.block_hash,
                            );
                            self.observe_production_publication(
                                generation,
                                live.period,
                                pbft,
                                final_chain,
                                observer,
                            );
                        }
                        if !published || self.composition.has_live_production_successor() {
                            return Ok(RuntimeActionFlow::Restart);
                        }
                        return Ok(RuntimeActionFlow::Exit(ConsensusRunExit {
                            generation,
                            reason: ConsensusRunReason::Completed,
                        }));
                    }
                    Some(proposed) if !proposed.is_valid => {
                        PbftManagerRuntimeActionResultCode::NoProgressContinue
                    }
                    Some(proposed) => {
                        self.composition
                            .require_execution_plan("certified preparation before writes")?;
                        let (request, prepared) = prepare_certified_pbft_application_finalization(
                            pbft,
                            dag_transaction,
                            final_chain,
                            proposed.block_rlp,
                            certified
                                .votes
                                .into_iter()
                                .map(|vote| vote.vote_rlp)
                                .collect(),
                            // The application root advances the PBFT period as
                            // soon as this exact leaf reports success. Waiting
                            // here preserves the legacy finalization barrier
                            // without reintroducing a manager-shaped wait port.
                            true,
                        )?;
                        self.observe_finalized_pillar(
                            generation,
                            prepared.pillar_observation.as_ref(),
                            observer,
                        );
                        if self.drive_application_finalization(
                            generation,
                            &request,
                            prepared.step,
                            ConsensusRuntimeServices {
                                pbft,
                                dag: dag_transaction,
                                final_chain,
                            },
                            FinalizationPorts {
                                signer,
                                transport,
                                evm,
                                observer,
                            },
                        )? {
                            PbftManagerRuntimeActionResultCode::ProgressRestartLoop
                        } else {
                            PbftManagerRuntimeActionResultCode::NoProgressContinue
                        }
                    }
                }
            }
        };
        Ok(RuntimeActionFlow::Report(result))
    }

    pub(super) fn run_synced_blocks<P, S, T, E, O>(
        &self,
        generation: u64,
        session: &RuntimeSessionGuard<'_>,
        action_scope: &mut Option<ApplicationOperationScope<'_>>,
        services: &ConsensusRuntimeServices<'_>,
        process: &P,
        ports: &FinalizationPorts<'_, S, T, E, O>,
    ) -> Result<RuntimeActionFlow>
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
            signer,
            transport,
            evm,
            observer,
        } = ports;
        let result = if matches!(self.composition, ApplicationComposition::Production(_)) {
            let queue = pbft.certified_sync_front();
            if let Some(queue) = queue {
                session.discard()?;
                drop(action_scope.take());
                let leaves = RuntimeSyncedLeaves {
                    runtime: self,
                    generation,
                    pbft,
                    final_chain,
                    process,
                    signer,
                    transport,
                };
                let mutation = || {
                    let operation = self.composition.mutation()?;
                    if !pbft.sync_front_matches(&queue) {
                        return Err(crate::ScheduledCertificateStale.into());
                    }
                    Ok(operation)
                };
                let accepted = match pbft.admit_synced_period(
                    queue.clone(),
                    dag_transaction,
                    final_chain,
                    &mut || self.slashing_submitters(final_chain),
                    &leaves,
                    mutation,
                ) {
                    Ok(accepted) => accepted,
                    Err(error) if error.is::<crate::ScheduledCertificateStale>() => {
                        return Ok(RuntimeActionFlow::Restart);
                    }
                    Err(error) => return Err(error),
                };
                let Some(accepted) = accepted else {
                    let _operation = self.composition.mutation()?;
                    if pbft.sync_front_matches(&queue) {
                        pbft.acknowledge_synced_period(&queue)?;
                    }
                    return Ok(RuntimeActionFlow::Restart);
                };
                let mut entries = accepted.current_cert_vote_rlps.into_iter();
                let mut votes = Vec::with_capacity(entries.len());
                let first_rlp = entries
                    .next()
                    .context("PRODUCTION_SYNC_CERTIFICATE_MISSING")?;
                let first = inspect_canonical_pbft_vote(&first_rlp)?;
                votes.push(crate::pbft_vote_payload::PbftVotePayloadRecord {
                    hash: first.vote_hash,
                    vote_rlp: first_rlp,
                });
                for vote_rlp in entries {
                    let vote = inspect_canonical_pbft_vote(&vote_rlp)?;
                    votes.push(crate::pbft_vote_payload::PbftVotePayloadRecord {
                        hash: vote.vote_hash,
                        vote_rlp,
                    });
                }
                let owner_generation = {
                    let scope = self.composition.callback()?;
                    if !pbft.sync_front_matches(&queue) {
                        return Ok(RuntimeActionFlow::Restart);
                    }
                    scope
                        .generation()
                        .context("PRODUCTION_SYNC_GENERATION_MISSING")?
                };
                let selected = ScheduledSyncedCertificate {
                    queue,
                    round: first.round,
                    step: first.step,
                    votes,
                    owner_generation,
                };
                match evm.publish_synced_certificate(&selected) {
                    Err(error)
                        if error.is::<SyncedCertificateRejected>()
                            || error.is::<crate::ProductionCertificateProofError>() =>
                    {
                        let operation = self.composition.mutation()?;
                        if pbft.sync_front_matches(&selected.queue) {
                            pbft.clear_period_data_queue();
                            drop(operation);
                            leaves.report_malicious_peer(
                                selected.queue.source_peer_id,
                                selected.queue.sync_generation,
                            )?;
                        }
                    }
                    Ok(true) => self.observe_production_publication(
                        generation,
                        selected.queue.entry_period,
                        pbft,
                        final_chain,
                        observer,
                    ),
                    Ok(false) => {}
                    Err(error) => return Err(error),
                }
                return Ok(RuntimeActionFlow::Restart);
            }
            PbftManagerRuntimeActionResultCode::StateActionDone
        } else {
            let leaves = RuntimeSyncedLeaves {
                runtime: self,
                generation,
                pbft,
                final_chain,
                process,
                signer,
                transport,
            };
            let outcome = {
                self.composition
                    .require_execution_plan("process_synced_pbft_blocks")?;
                let _operation = self.composition.mutation()?;
                pbft.process_synced_pbft_blocks(
                    dag_transaction,
                    final_chain,
                    || self.slashing_submitters(final_chain),
                    &leaves,
                    |accepted| {
                        let request = PbftApplicationFinalizationRequest {
                            period_data_rlp: accepted.period_data_rlp,
                            current_cert_vote_rlps: accepted.current_cert_vote_rlps,
                            synchronous: true,
                        };
                        let prepared = prepare_pbft_application_finalization(
                            pbft,
                            dag_transaction,
                            final_chain,
                            request.clone(),
                        )?;
                        self.observe_finalized_pillar(
                            generation,
                            prepared.pillar_observation.as_ref(),
                            observer,
                        );
                        self.drive_application_finalization(
                            generation,
                            &request,
                            prepared.step,
                            ConsensusRuntimeServices {
                                pbft,
                                dag: dag_transaction,
                                final_chain,
                            },
                            FinalizationPorts {
                                signer,
                                transport,
                                evm,
                                observer,
                            },
                        )
                    },
                )
            }?;
            if outcome.finalized_entries > 0 {
                PbftManagerRuntimeActionResultCode::ProgressRestartLoop
            } else {
                PbftManagerRuntimeActionResultCode::StateActionDone
            }
        };
        Ok(RuntimeActionFlow::Report(result))
    }
}

#[cfg(test)]
mod tests {
    use super::PillarVoteRetry;

    #[test]
    fn pillar_vote_retry_limits_each_period_and_hash() {
        let mut retry = PillarVoteRetry::default();
        assert!(retry.due(11, [1; 32], 0));
        assert!(!retry.due(11, [1; 32], 999));
        assert!(retry.due(11, [1; 32], 1000));
        assert!(retry.due(11, [2; 32], 1000));
        assert!(retry.due(21, [2; 32], 1000));
        assert!(!retry.due(21, [2; 32], 1001));
    }
}
