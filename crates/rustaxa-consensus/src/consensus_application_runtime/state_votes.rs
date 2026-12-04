//! Prepares, signs, and publishes bound state votes and proposal egress.

use super::*;

#[allow(
    clippy::large_enum_variant,
    reason = "Keep signed wallet votes inline between signing and admission."
)]
enum BoundStateVote {
    Signed(PbftGeneratedVote),
    Retained(Vec<u8>),
}

impl ConsensusApplicationRuntime {
    pub(super) fn sign_bound_pbft_vote<S: ConsensusSigningPort>(
        &self,
        generation: u64,
        final_chain: &FinalChain,
        pbft: &PbftService,
        vrf: PbftVoteVrfRequest,
        signer: &S,
    ) -> Result<Option<PbftGeneratedVote>> {
        let wallet_index = vrf.input().wallet_index;
        let effect_id = self.next_effect_in_scope(generation)?;
        let report = signer.prove_vrf(&ConsensusVrfRequest {
            effect_id,
            wallet_index,
            message: vrf.message().to_vec(),
        })?;
        self.validate_report_in_scope(effect_id, report.effect_id)?;
        let proof = Self::checked_vrf_report(report)?;
        let Some(signing) = pbft.prepare_state_vote_signing_inner(final_chain, vrf, proof)? else {
            return Ok(None);
        };
        let effect_id = self.next_effect_in_scope(generation)?;
        let report = signer.sign_digest(&ConsensusSignRequest {
            effect_id,
            wallet_index,
            digest: signing.signing_hash().0,
        })?;
        self.validate_report_in_scope(effect_id, report.effect_id)?;
        Ok(Some(complete_pbft_vote_signing(
            signing,
            Self::checked_signature(report)?,
        )?))
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Vote execution uses independent signing, network, and result ports."
    )]
    pub(super) fn run_bound_state_vote<
        S: ConsensusSigningPort,
        T: ConsensusTransportPort,
        E: ConsensusExecutionPort,
    >(
        &self,
        generation: u64,
        mut action_generation: u64,
        state: PbftManagerRuntimeStateCode,
        request: ConsensusStateActionRequest,
        services: ConsensusRuntimeServices<'_>,
        signer: &S,
        transport: &T,
        execution: &E,
    ) -> Result<Option<(bool, bool)>> {
        let pbft = services.pbft;
        let (initial, batch) = {
            let operation = self.composition.callback()?;
            if operation.generation() != Some(action_generation) {
                return Ok(None);
            }
            let manager = pbft.manager_snapshot();
            ensure!(
                manager.state == state,
                "PRODUCTION_BOUND_VOTE_CURSOR_MISMATCH"
            );
            (
                manager,
                compose_bound_state_vote(pbft, services.final_chain, services.dag, request)?,
            )
        };
        let flags = Some((batch.go_finish_state, batch.loop_back_finish_state));
        let task_limit = if state == PbftManagerRuntimeStateCode::FinishPolling {
            2
        } else {
            1
        };
        ensure!(
            batch.votes.len() <= task_limit,
            "PRODUCTION_BOUND_VOTE_TASK_COUNT"
        );
        for (index, task) in batch.votes.iter().enumerate() {
            let manager = if index == 0 {
                initial.clone()
            } else {
                let operation = self.composition.callback()?;
                if operation.generation() != Some(action_generation) {
                    return Ok(None);
                }
                let observed = pbft.manager_snapshot();
                if (
                    observed.state,
                    observed.period,
                    observed.round,
                    observed.step,
                ) != (initial.state, initial.period, initial.round, initial.step)
                    || !compose_bound_state_vote(pbft, services.final_chain, services.dag, request)?
                        .votes
                        .contains(task)
                {
                    return Ok(None);
                }
                observed
            };
            let Some(next) = self.run_bound_state_vote_task(
                generation,
                action_generation,
                &manager,
                request,
                task,
                &services,
                signer,
                transport,
                execution,
            )?
            else {
                return Ok(None);
            };
            action_generation = next;
        }
        Ok(flags)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Each vote uses its own task data with the current runtime and host ports."
    )]
    fn run_bound_state_vote_task<
        S: ConsensusSigningPort,
        T: ConsensusTransportPort,
        E: ConsensusExecutionPort,
    >(
        &self,
        generation: u64,
        action_generation: u64,
        manager: &crate::pbft_manager::PbftManagerRuntimeSnapshot,
        request: ConsensusStateActionRequest,
        task: &ConsensusStateVoteTask,
        services: &ConsensusRuntimeServices<'_>,
        signer: &S,
        transport: &T,
        execution: &E,
    ) -> Result<Option<u64>> {
        let ApplicationComposition::Production(source) = &self.composition else {
            bail!("PRODUCTION_BOUND_VOTE_OWNER_REQUIRED");
        };
        let pbft = services.pbft;
        let final_chain = services.final_chain;
        use ConsensusStateVoteCommit::{MarkNextVotedNull, MarkNextVotedValue, SaveCertVotedBlock};
        use PbftManagerRuntimeStateCode::{Certify, Filter, Finish, FinishPolling};
        let null = task.block_hash.is_zero();
        let mode = match (manager.state, task.vote_type, task.commit, null) {
            (Filter, PbftVoteType::Soft, ConsensusStateVoteCommit::None, false) => {
                task.step == PbftVoteType::Soft as u64
            }
            (Certify, PbftVoteType::Cert, SaveCertVotedBlock, false) => {
                task.step == PbftVoteType::Cert as u64
            }
            (Finish, PbftVoteType::Next, ConsensusStateVoteCommit::None, _) => {
                task.step >= 4 && task.step.is_multiple_of(2)
            }
            (FinishPolling, PbftVoteType::Next, MarkNextVotedNull, true)
            | (FinishPolling, PbftVoteType::Next, MarkNextVotedValue, false) => {
                task.step >= 5 && !task.step.is_multiple_of(2)
            }
            _ => false,
        };
        ensure!(
            mode && task.period == manager.period
                && task.round == manager.round
                && task.step == manager.step,
            "PRODUCTION_BOUND_VOTE_TASK_MISMATCH"
        );
        let proof = if null {
            ensure!(
                task.proposed_block_rlp.is_empty(),
                "PRODUCTION_NULL_VOTE_HAS_CANDIDATE"
            );
            None
        } else {
            let link = rustaxa_types::pbft::PbftBlockLink::try_from(
                rustaxa_types::codec::rlp::pbft::SignedPbftBlockRlp::new(&task.proposed_block_rlp),
            )?;
            ensure!(
                link.block_hash == task.block_hash && link.period == task.period,
                "PRODUCTION_BOUND_VOTE_TASK_MISMATCH"
            );
            match execution
                .check_proposal_transactions(&task.proposed_block_rlp, action_generation)?
            {
                None => return Ok(None),
                Some(ProposalExecutionCheck::Invalid) => return Ok(Some(action_generation)),
                Some(ProposalExecutionCheck::Unavailable(_))
                    if final_chain.uses_imported_concrete_state() =>
                {
                    return Ok(Some(action_generation));
                }
                Some(ProposalExecutionCheck::Unavailable(reason)) => {
                    bail!("PRODUCTION_BOUND_VOTE_EXECUTION_UNAVAILABLE: {reason:?}");
                }
                Some(ProposalExecutionCheck::Checked(proof)) => Some(proof),
            }
        };
        let current = |operation: &ApplicationOperationScope<'_>, writing| {
            let same_generation = if writing {
                operation.follows(Some(action_generation))
            } else {
                operation.generation() == Some(action_generation)
            };
            let Some(proof) = &proof else {
                return Ok(same_generation);
            };
            if !same_generation
                && !compose_bound_state_vote(pbft, final_chain, services.dag, request)?
                    .votes
                    .contains(task)
            {
                return Ok(false);
            }
            source.check_proposal_vote(
                proof,
                operation,
                &task.proposed_block_rlp,
                task.period,
                writing,
                services,
            )
        };
        let split_slots = task.vote_type == PbftVoteType::Next && !task.step.is_multiple_of(2);
        let (signed, conflicted) = {
            let operation = self.composition.callback()?;
            if pbft.manager_snapshot() != *manager || !current(&operation, false)? {
                return Ok(None);
            }
            let configured_voters: std::collections::HashSet<_> = self
                .signing_identities
                .iter()
                .map(|identity| identity.address)
                .collect();
            ensure!(
                configured_voters.len() == self.signing_identities.len(),
                "PRODUCTION_BOUND_VOTE_DUPLICATE_WALLET"
            );
            let mut current_voters = std::collections::HashMap::new();
            for stored in pbft.verified_votes_own_vote_records()? {
                let vote = inspect_canonical_pbft_vote(&stored.vote_rlp)?;
                ensure!(
                    vote.signature_valid && vote.vote_hash == stored.hash,
                    "PRODUCTION_BOUND_VOTE_STORED_IDENTITY_MISMATCH"
                );
                if vote.period == task.period && vote.round == task.round && vote.step == task.step
                {
                    let key = (
                        vote.recovered_voter,
                        split_slots && vote.block_hash.is_zero(),
                    );
                    ensure!(
                        task.vote_type != PbftVoteType::Next
                            || vote.vote_type == PbftVoteType::Next,
                        "PRODUCTION_BOUND_VOTE_STORED_TYPE_MISMATCH"
                    );
                    ensure!(
                        current_voters
                            .insert(key, (vote, stored.vote_rlp))
                            .is_none(),
                        "PRODUCTION_BOUND_VOTE_DUPLICATE_STORED_SLOT"
                    );
                }
            }
            if task.commit == SaveCertVotedBlock
                && self.signing_identities.iter().any(|identity| {
                    current_voters
                        .get(&(ethereum_types::H160(identity.address), false))
                        .is_some_and(|(vote, _)| {
                            vote.block_hash != task.block_hash
                                || vote.vote_type != task.vote_type
                                || vote.recovered_public_key != identity.node_public_key
                        })
                })
            {
                return Ok(Some(action_generation));
            }
            let mut signed = Vec::new();
            let mut conflicted = false;
            for identity in &self.signing_identities {
                let voter = ethereum_types::H160(identity.address);
                if let Some((vote, vote_rlp)) = current_voters.remove(&(voter, split_slots && null))
                {
                    let matches = vote.block_hash == task.block_hash
                        && vote.vote_type == task.vote_type
                        && vote.recovered_public_key == identity.node_public_key;
                    if matches {
                        signed.push(BoundStateVote::Retained(vote_rlp));
                    }
                    conflicted |= !matches;
                    continue;
                }
                let vrf = prepare_pbft_vote_vrf(PbftVoteGenerationPublicInput {
                    wallet_index: identity.wallet_index,
                    block_hash: task.block_hash,
                    vote_type: task.vote_type,
                    period: task.period,
                    round: task.round,
                    step: task.step,
                    voter,
                    voter_public_key: identity.node_public_key,
                    vrf_public_key: identity.vrf_public_key,
                })?;
                if let Some(vote) =
                    self.sign_bound_pbft_vote(generation, final_chain, pbft, vrf, signer)?
                {
                    signed.push(BoundStateVote::Signed(vote));
                }
            }
            (signed, conflicted)
        };
        if signed.is_empty() && (conflicted || task.commit == ConsensusStateVoteCommit::None) {
            return Ok(Some(action_generation));
        }
        let egress = {
            let operation = self.composition.mutation()?;
            if pbft.manager_snapshot() != *manager || !current(&operation, true)? {
                return Ok(None);
            }
            let mut egress = Vec::new();
            for vote in signed {
                use crate::pbft_service::VoteHandoffSource;
                let (vote_rlp, source) = match vote {
                    BoundStateVote::Retained(vote_rlp) => (vote_rlp, VoteHandoffSource::Retained),
                    BoundStateVote::Signed(vote) => {
                        let admission = pbft.admit_state_vote_with_slashing_resolver(
                            final_chain,
                            task,
                            &vote,
                            || bail!("PRODUCTION_BOUND_VOTE_SLASHING_UNAVAILABLE"),
                        )?;
                        ensure!(
                            admission.transaction.transition_published,
                            "PRODUCTION_BOUND_VOTE_ADMISSION_NOT_PUBLISHED: {}",
                            admission.transaction.persistence_error_code
                        );
                        if !admission.validation.accepted {
                            continue;
                        }
                        (vote.vote_rlp, VoteHandoffSource::New)
                    }
                };
                egress.push(ProposalEgressPacket::Vote(
                    GossipVoteRequest {
                        effect_id: self.next_effect_in_scope(generation)?,
                        vote_rlp,
                        proposed_block_rlp: task.proposed_block_rlp.clone(),
                        rebroadcast: false,
                    },
                    Some(source),
                ));
            }
            operation.bind_admitted_vote_egress(egress)?
        };
        let sent = self.send_proposal_egress(egress, pbft, transport, false)?;
        let current_generation = match sent {
            OwnedVoteTransport::Completed(generation) => generation,
            OwnedVoteTransport::Stale | OwnedVoteTransport::Incomplete => return Ok(None),
        };
        if task.commit == ConsensusStateVoteCommit::None {
            return Ok(Some(current_generation));
        }
        let operation = self.composition.mutation()?;
        if !operation.follows(Some(current_generation)) || pbft.manager_snapshot() != *manager {
            return Ok(None);
        }
        pbft.commit_state_vote_task(task)?;
        Ok(operation.generation())
    }

    pub(super) fn send_persisted_proposal<T: ConsensusTransportPort>(
        &self,
        generation: u64,
        packets: Vec<ProposalEgressPacket>,
        pbft: &PbftService,
        transport: &T,
        require_delivery: bool,
    ) -> Result<OwnedVoteTransport> {
        self.send_proposal_egress(
            ProposalEgressBatch::from_generation(generation, packets),
            pbft,
            transport,
            require_delivery,
        )
    }

    pub(super) fn send_proposal_egress<T: ConsensusTransportPort>(
        &self,
        mut batch: ProposalEgressBatch,
        pbft: &PbftService,
        transport: &T,
        require_delivery: bool,
    ) -> Result<OwnedVoteTransport> {
        let ApplicationComposition::Production(source) = &self.composition else {
            bail!("PRODUCTION_PROPOSAL_OWNER_MISSING");
        };
        let mut generation = batch.generation();
        loop {
            let (packet, lease) = match batch.next(source, generation)? {
                NextProposalEgress::Exhausted => {
                    return Ok(OwnedVoteTransport::Completed(generation));
                }
                NextProposalEgress::Stale => return Ok(OwnedVoteTransport::Stale),
                NextProposalEgress::Send(packet, lease) => (packet, lease),
            };
            let request_id = packet.effect_id();
            let is_rewards = matches!(packet, ProposalEgressPacket::VoteBundle(_));
            let report = packet.send(transport, pbft);
            let completion = lease.finish()?;
            if let Some(token) = completion.pending {
                let _operation = self.composition.mutation()?;
                pbft.network_service().cancel_egress(token)?;
            }
            if let Some(lane) = completion.abandoned_lane {
                let _operation = self.composition.mutation()?;
                pbft.network_service()
                    .cancel_proposal_egress_effects(lane, request_id.sequence)?;
            }
            let report = report?;
            self.validate_report_in_scope(request_id, report.effect_id)?;
            if require_delivery && !report.succeeded {
                return Ok(OwnedVoteTransport::Incomplete);
            }
            ensure!(
                !is_rewards || report.succeeded,
                "CONSENSUS_PROPOSAL_REWARD_GOSSIP_FAILED: {}",
                report.error_code
            );
            if !completion.complete {
                if !completion.started
                    && !report.succeeded
                    && report.error_code == "TRANSPORT_UNAVAILABLE"
                {
                    let operation = self.composition.callback()?;
                    if operation.generation() != Some(generation) {
                        return Ok(OwnedVoteTransport::Stale);
                    }
                    continue;
                }
                ensure!(!report.succeeded, "PRODUCTION_PROPOSAL_EGRESS_INCOMPLETE");
                return Ok(OwnedVoteTransport::Incomplete);
            }
            generation = completion.generation;
        }
    }
}
