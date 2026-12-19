//! Selects and publishes native PBFT proposal votes.

use super::*;
use rustaxa_types::validator_signals::consensus::PreparationOutcome;

mod prepare;

use prepare::PreparedValueProposal;

impl ConsensusApplicationRuntime {
    #[allow(
        clippy::too_many_arguments,
        reason = "The round clock bounds local order selection."
    )]
    pub(super) fn run_value_proposal<P, S, T, E, O>(
        &self,
        generation: u64,
        timing: ConsensusTimingOrigins,
        session: &RuntimeSessionGuard<'_>,
        services: &ConsensusRuntimeServices<'_>,
        process: &P,
        ports: &FinalizationPorts<'_, S, T, E, O>,
        vote_execution: &mut state_votes::VoteExecution,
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
            signer, transport, ..
        } = ports;

        let Some(PreparedValueProposal {
            live,
            candidates,
            mut reward_votes_bundle_rlp,
            publish_selected_block,
        }) = self.prepare_value_proposal(generation, timing, session, services, process, ports)?
        else {
            return Ok(RuntimeActionFlow::Restart);
        };
        let gossip_rewards = |bundle: Vec<u8>| -> Result<()> {
            if bundle.is_empty() {
                return Ok(());
            }
            let effect_id = self.next_effect(generation)?;
            let report = {
                let request = &GossipVoteBundleRequest {
                    effect_id,
                    votes_bundle_rlp: bundle,
                    rebroadcast: false,
                };
                self.composition
                    .callback()
                    .and_then(|_operation| transport.gossip_vote_bundle(request))
            }?;
            self.validate_report(effect_id, report.effect_id)?;
            ensure!(
                report.succeeded,
                "CONSENSUS_PROPOSAL_REWARD_GOSSIP_FAILED: {}",
                report.error_code
            );
            Ok(())
        };
        if !candidates.is_empty() {
            let owner_write = if let ApplicationComposition::Production(source) = &self.composition
            {
                let operation = self.composition.mutation()?;
                let mut current = pbft.manager_snapshot() == live;
                for candidate in &candidates {
                    let proof = candidate
                        .execution
                        .as_ref()
                        .context("PRODUCTION_PROPOSAL_EXECUTION_PROOF_MISSING")?;
                    current &= source.check_proposal_vote(
                        proof,
                        &operation,
                        &candidate.block_rlp,
                        candidate.task.period,
                        true,
                        services,
                    )?;
                }
                if !current {
                    for candidate in &candidates {
                        if let Some(proof) = &candidate.execution {
                            proof.observe_revalidation(PreparationOutcome::Unavailable);
                        }
                    }
                    drop(operation);
                    session.discard()?;
                    return Ok(RuntimeActionFlow::Restart);
                }
                Some(operation)
            } else {
                None
            };
            let production = owner_write.is_some();
            let selected_candidates = if publish_selected_block {
                let policy = {
                    let _operation = self.composition.mutation()?;
                    pbft.value_proposal_admission_request(live.period, ethereum_types::H256::zero())
                };
                let selection = {
                    let selection = PbftLocalProposalSelectionRequest {
                        candidates: candidates
                            .iter()
                            .map(|candidate| PbftLocalProposalCandidate {
                                block_rlp: candidate.block_rlp.clone(),
                                vote_rlp: candidate.vote.vote_rlp.clone(),
                            })
                            .collect(),
                        period: live.period,
                        round: live.round,
                        pbft_gas_limit: policy.pbft_gas_limit,
                        extra_data_required: policy.extra_data_required,
                        pillar_block_required: policy.pillar_block_required,
                    };
                    let _operation = self.composition.mutation()?;
                    pbft.select_local_proposal_candidate(final_chain, dag_transaction, selection)
                }?;
                if !selection.selected {
                    Vec::new()
                } else {
                    vec![
                        candidates
                            .into_iter()
                            .nth(selection.selected_index as usize)
                            .ok_or_else(|| {
                                anyhow::anyhow!("CONSENSUS_PROPOSAL_SELECTED_INDEX_INVALID")
                            })?,
                    ]
                }
            } else {
                // A later-round re-proposal keeps the certified block fixed and
                // contributes every eligible local wallet's fresh proposal vote.
                candidates
            };
            let mut production_egress = Vec::new();
            if !selected_candidates.is_empty() {
                if !production {
                    gossip_rewards(std::mem::take(&mut reward_votes_bundle_rlp))?;
                }
                for PreparedProposalVote {
                    block_rlp,
                    vote: generated,
                    task,
                    execution: checked,
                } in selected_candidates
                {
                    if production {
                        use rustaxa_types::validator_signals::{Event, record};
                        record(|| {
                            Event::new("pbft", "local_proposal_selected")
                                .number("period", task.period)
                                .number("round", task.round)
                                .number("step", task.step)
                                .digest("candidate", task.block_hash.0)
                        });
                    }
                    if publish_selected_block {
                        {
                            let block_rlp = block_rlp.clone();
                            let _operation = self.composition.mutation()?;
                            pbft.publish_local_proposed_block_effect(block_rlp)
                        }?;
                    }
                    let mut resolved_submitters = None;
                    let admission = {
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
                        "CONSENSUS_PROPOSAL_VOTE_ADMISSION_NOT_PUBLISHED: {}",
                        admission.transaction.persistence_error_code
                    );
                    if admission.validation.accepted
                        && let Some(proof) = checked
                    {
                        proof.observe_revalidation(PreparationOutcome::Applied);
                        vote_execution.save(PbftVoteType::Propose, task.round, proof);
                    }
                    if let Some(effect) = admission.slashing_transaction_effect.as_ref() {
                        self.composition
                            .require_execution_plan("split slashing signing and submission")?;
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
                    if production && admission.validation.accepted {
                        if !reward_votes_bundle_rlp.is_empty() {
                            production_egress.push(ProposalEgressPacket::VoteBundle(
                                GossipVoteBundleRequest {
                                    effect_id: self.next_effect_in_scope(generation)?,
                                    votes_bundle_rlp: std::mem::take(&mut reward_votes_bundle_rlp),
                                    rebroadcast: false,
                                },
                            ));
                        }
                        production_egress.push(ProposalEgressPacket::Vote(
                            GossipVoteRequest {
                                effect_id: self.next_effect_in_scope(generation)?,
                                vote_rlp: generated.vote_rlp,
                                proposed_block_rlp: block_rlp,
                                rebroadcast: false,
                            },
                            Some(crate::pbft_service::VoteHandoffSource::New),
                        ));
                    } else if admission.validation.accepted {
                        // Admission is durable before transport. A failed gossip must
                        // not retry with a new timestamp and create a conflicting vote;
                        // periodic own-vote broadcast owns eventual retransmission.
                        let _report = self.gossip_vote(
                            generation,
                            generated.vote_rlp,
                            block_rlp,
                            false,
                            transport,
                        )?;
                    }
                }
            }
            if let Some(write) = owner_write {
                let egress = write.bind_admitted_vote_egress(production_egress)?;
                drop(write);
                let sent = self.send_proposal_egress(egress, pbft, transport, false, || {
                    self.stop_requested(generation, process)
                })?;
                if matches!(sent, OwnedVoteTransport::Incomplete)
                    && self.stop_requested(generation, process)?
                {
                    session.discard()?;
                    return Ok(RuntimeActionFlow::Restart);
                }
            }
        }

        Ok(RuntimeActionFlow::Report(
            PbftManagerRuntimeActionResultCode::StateActionDone,
        ))
    }
}
