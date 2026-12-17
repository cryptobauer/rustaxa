//! Selects eligible proposers and signs locally prepared candidate votes.

use super::*;

use crate::pbft_manager::PbftManagerRuntimeSnapshot;

pub(super) struct PreparedValueProposal {
    pub(super) live: PbftManagerRuntimeSnapshot,
    pub(super) candidates: Vec<PreparedProposalVote>,
    pub(super) reward_votes_bundle_rlp: Vec<u8>,
    pub(super) publish_selected_block: bool,
}

impl ConsensusApplicationRuntime {
    pub(super) fn prepare_value_proposal<P, S, T, E, O>(
        &self,
        generation: u64,
        timing: ConsensusTimingOrigins,
        session: &RuntimeSessionGuard<'_>,
        services: &ConsensusRuntimeServices<'_>,
        process: &P,
        ports: &FinalizationPorts<'_, S, T, E, O>,
    ) -> Result<Option<PreparedValueProposal>>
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
        let &FinalizationPorts { signer, evm, .. } = ports;
        let (live, proposed_voters) = {
            let operation = self.composition.callback()?;
            let live = pbft.manager_snapshot();
            let mut voters = std::collections::HashSet::new();
            if operation.generation().is_some() {
                for record in pbft.verified_votes_own_vote_records()? {
                    let vote =
                        crate::pbft_vote_validation::inspect_canonical_pbft_vote(&record.vote_rlp)?;
                    ensure!(
                        vote.signature_valid && vote.vote_hash == record.hash,
                        "PRODUCTION_PROPOSAL_STORED_VOTE_IDENTITY_MISMATCH"
                    );
                    if vote.period == live.period && vote.round == live.round && vote.step == 1 {
                        ensure!(
                            vote.vote_type == PbftVoteType::Propose,
                            "PRODUCTION_PROPOSAL_STORED_VOTE_TYPE_MISMATCH"
                        );
                        voters.insert(vote.recovered_voter.0);
                    }
                }
            }
            (live, voters)
        };
        let mut eligible = Vec::new();
        for identity in &self.signing_identities {
            if proposed_voters.contains(&identity.address) {
                continue;
            }
            let request = prepare_public_proposer_vrf(PbftPublicProposerSortitionInput {
                wallet_index: identity.wallet_index,
                pbft_period: live.period,
                pbft_round: live.round,
                vrf_public_key: identity.vrf_public_key,
                voter_public_key: identity.node_public_key,
                voter: ethereum_types::H160(identity.address),
            })?;
            let proof = self.prove_vrf(
                generation,
                identity.wallet_index,
                request.message().to_vec(),
                signer,
            )?;
            let proposer = {
                let _operation = self.composition.mutation()?;
                pbft.complete_public_proposer_sortition(final_chain, request, proof)
            }?;
            if proposer.accepted {
                eligible.push(identity.wallet_index);
            }
        }
        let (timestamp, elapsed) = {
            let operation = self.composition.callback()?;
            let elapsed = operation.generation().map(|_| {
                (
                    std::time::Instant::now(),
                    timing.round_elapsed_ms(process.now_millis()),
                )
            });
            (process.unix_time_seconds(), elapsed)
        };
        let (action, proposal_generation) = {
            let operation = self.composition.mutation()?;
            if operation.generation().is_some() && pbft.manager_snapshot() != live {
                session.discard()?;
                return Ok(None);
            }
            (
                compose_timed_value_proposal(
                    pbft,
                    final_chain,
                    dag_transaction,
                    timestamp,
                    eligible,
                    operation.generation().is_none(),
                    elapsed,
                )?,
                operation.generation(),
            )
        };
        let stale_proposal = Cell::new(false);
        let prepare_proposal_vote =
            |wallet_index: u64, block_rlp: Vec<u8>| -> Result<Option<PreparedProposalVote>> {
                let checked = if let Some(owner_generation) = proposal_generation {
                    match crate::consensus_application_runtime::state_votes::observe_execution(
                        &live,
                        PbftVoteType::Propose,
                        &block_rlp,
                        |port_called| {
                            *port_called = true;
                            evm.check_proposal_transactions(&block_rlp, owner_generation)
                        },
                    )? {
                        None => {
                            stale_proposal.set(true);
                            return Ok(None);
                        }
                        Some(ProposalExecutionCheck::Invalid) => return Ok(None),
                        Some(ProposalExecutionCheck::Unavailable(_))
                            if final_chain.uses_imported_concrete_state() =>
                        {
                            return Ok(None);
                        }
                        Some(ProposalExecutionCheck::Unavailable(reason)) => {
                            bail!("PRODUCTION_PROPOSAL_EXECUTION_UNAVAILABLE: {reason:?}");
                        }
                        Some(ProposalExecutionCheck::Checked(proof)) => Some(proof),
                    }
                } else {
                    None
                };
                let identity = self
                    .signing_identities
                    .get(wallet_index as usize)
                    .filter(|identity| identity.wallet_index == wallet_index)
                    .ok_or_else(|| anyhow::anyhow!("CONSENSUS_PROPOSAL_SIGNER_MISSING"))?;
                let link = rustaxa_types::pbft::PbftBlockLink::try_from(
                    rustaxa_types::codec::rlp::pbft::SignedPbftBlockRlp::new(&block_rlp),
                )?;
                let vrf = prepare_pbft_vote_vrf(PbftVoteGenerationPublicInput {
                    wallet_index,
                    block_hash: link.block_hash,
                    vote_type: PbftVoteType::Propose,
                    period: live.period,
                    round: live.round,
                    step: 1,
                    voter: ethereum_types::H160(identity.address),
                    voter_public_key: identity.node_public_key,
                    vrf_public_key: identity.vrf_public_key,
                })?;
                let generated = if let Some(checked) = checked.as_ref() {
                    let ApplicationComposition::Production(source) = &self.composition else {
                        bail!("PRODUCTION_PROPOSAL_OWNER_MISSING");
                    };
                    let operation = self.composition.callback()?;
                    if !source.check_proposal_vote(
                        checked,
                        &operation,
                        &block_rlp,
                        live.period,
                        false,
                        services,
                    )? || pbft.manager_snapshot() != live
                    {
                        stale_proposal.set(true);
                        return Ok(None);
                    }
                    let Some(generated) =
                        self.sign_bound_pbft_vote(generation, final_chain, pbft, vrf, signer)?
                    else {
                        return Ok(None);
                    };
                    generated
                } else {
                    let proof =
                        self.prove_vrf(generation, wallet_index, vrf.message().to_vec(), signer)?;
                    let Some(signing) = {
                        self.composition
                            .require_execution_plan("prepare_state_vote_signing")?;
                        let _operation = self.composition.mutation()?;
                        pbft.prepare_state_vote_signing(final_chain, vrf, proof)
                    }?
                    else {
                        return Ok(None);
                    };
                    let digest = signing.signing_hash();
                    let signature = self.sign_digest(generation, wallet_index, digest.0, signer)?;
                    complete_pbft_vote_signing(signing, signature)?
                };
                let task = ConsensusStateVoteTask {
                    period: live.period,
                    round: live.round,
                    step: 1,
                    vote_type: PbftVoteType::Propose,
                    block_hash: link.block_hash,
                    proposed_block_rlp: block_rlp.clone(),
                    commit: ConsensusStateVoteCommit::None,
                };
                Ok(Some(PreparedProposalVote {
                    block_rlp,
                    vote: generated,
                    task,
                    execution: checked,
                }))
            };

        let mut candidates = Vec::new();
        let mut reward_votes_bundle_rlp = Vec::new();
        let mut publish_selected_block = false;
        match action {
            ConsensusValueProposalAction::NoWork => {}
            ConsensusValueProposalAction::Repropose {
                eligible_wallet_indices,
                block_rlp,
                reward_votes_bundle_rlp: rewards,
            } => {
                reward_votes_bundle_rlp = rewards;
                for wallet_index in eligible_wallet_indices {
                    if let Some(candidate) = prepare_proposal_vote(wallet_index, block_rlp.clone())?
                    {
                        candidates.push(candidate);
                    }
                }
            }
            ConsensusValueProposalAction::Build {
                eligible_wallet_indices,
                unsigned,
                reward_votes_bundle_rlp: rewards,
            } => {
                reward_votes_bundle_rlp = rewards;
                publish_selected_block = true;
                for wallet_index in eligible_wallet_indices {
                    let identity = self
                        .signing_identities
                        .get(wallet_index as usize)
                        .filter(|identity| identity.wallet_index == wallet_index)
                        .context("CONSENSUS_PROPOSAL_SIGNER_MISSING")?;
                    let signature = if let Some(expected) = proposal_generation {
                        let operation = self.composition.callback()?;
                        if operation.generation() != Some(expected)
                            || pbft.manager_snapshot() != live
                        {
                            drop(operation);
                            session.discard()?;
                            return Ok(None);
                        }
                        let effect_id = self.next_effect_in_scope(generation)?;
                        let report = signer.sign_digest(&ConsensusSignRequest {
                            effect_id,
                            wallet_index,
                            digest: unsigned.signing_hash,
                        })?;
                        self.validate_report_in_scope(effect_id, report.effect_id)?;
                        Self::checked_signature(report)?
                    } else {
                        self.sign_digest(generation, wallet_index, unsigned.signing_hash, signer)?
                    };
                    let block_rlp = complete_value_proposal_signing(unsigned.clone(), signature)?;
                    let metadata = rustaxa_types::PbftBlockMetadata::try_from(
                        rustaxa_types::codec::rlp::pbft::SignedPbftBlockRlp::new(&block_rlp),
                    )?;
                    ensure!(
                        metadata.author.0 == identity.address,
                        "CONSENSUS_VALUE_PROPOSAL_SIGNER_MISMATCH"
                    );
                    if let Some(candidate) = prepare_proposal_vote(wallet_index, block_rlp)? {
                        candidates.push(candidate);
                    }
                }
            }
        }
        if stale_proposal.get() {
            session.discard()?;
            return Ok(None);
        }

        Ok(Some(PreparedValueProposal {
            live,
            candidates,
            reward_votes_bundle_rlp,
            publish_selected_block,
        }))
    }
}
