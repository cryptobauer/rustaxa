//! Prepares, signs, and publishes bound state votes.

mod egress;
mod execution;

pub(super) use execution::{VoteExecution, observe_execution};

use super::*;
use crate::consensus_state_actions::{compose_observed_bound_state_vote, observe_cert_stage};
use rustaxa_types::validator_signals::consensus::{
    CERT_DECISIONS, CertStageInFlight, PreparationOutcome,
};
use rustaxa_types::validator_signals::{Event, record};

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
        vote_execution: &mut VoteExecution,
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
                compose_observed_bound_state_vote(
                    pbft,
                    services.final_chain,
                    services.dag,
                    request,
                )?,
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
                vote_execution,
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
        vote_execution: &mut VoteExecution,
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
        let cert = task.vote_type == PbftVoteType::Cert;
        if cert {
            observe_cert_stage(
                2,
                "cert_task",
                task.period,
                task.round,
                task.step,
                task.block_hash,
            );
        }
        let in_flight = cert.then(|| CertStageInFlight::start(0, task.period));
        let deferred = || {
            if cert {
                CERT_DECISIONS.increment(3);
                record(|| {
                    Event::new("pbft", "cert_task_deferred")
                        .number("period", task.period)
                        .number("round", task.round)
                        .number("step", task.step)
                        .digest("candidate", task.block_hash.0)
                });
            }
        };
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
            let checked = observe_execution(
                manager,
                task.vote_type,
                &task.proposed_block_rlp,
                |port_called| {
                    vote_execution.check(
                        task.vote_type,
                        task.period,
                        task.round,
                        &task.proposed_block_rlp,
                        || {
                            *port_called = true;
                            execution.check_proposal_transactions(
                                &task.proposed_block_rlp,
                                action_generation,
                            )
                        },
                    )
                },
            )?;
            match checked {
                None => {
                    deferred();
                    return Ok(None);
                }
                Some(ProposalExecutionCheck::Invalid) => {
                    if cert {
                        CERT_DECISIONS.increment(2);
                    }
                    return Ok(Some(action_generation));
                }
                Some(ProposalExecutionCheck::Unavailable(_))
                    if final_chain.uses_imported_concrete_state() =>
                {
                    deferred();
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
                if let Some(proof) = &proof {
                    proof.observe_revalidation(PreparationOutcome::Unavailable);
                }
                deferred();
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
        let (egress, applied) = {
            let operation = self.composition.mutation()?;
            if pbft.manager_snapshot() != *manager || !current(&operation, true)? {
                if let Some(proof) = &proof {
                    proof.observe_revalidation(PreparationOutcome::Unavailable);
                }
                deferred();
                return Ok(None);
            }
            let mut egress = Vec::new();
            let mut cert_admitted = false;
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
                        cert_admitted |= cert
                            && admission
                                .transaction
                                .outcome
                                .add_outcome
                                .is_some_and(|add| add.inserted);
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
            let applied = !egress.is_empty();
            if applied && let Some(proof) = &proof {
                proof.observe_revalidation(PreparationOutcome::Applied);
            }
            if cert_admitted {
                CERT_DECISIONS.increment(4);
                observe_cert_stage(
                    3,
                    "local_admission",
                    task.period,
                    task.round,
                    task.step,
                    task.block_hash,
                );
            }
            (operation.bind_admitted_vote_egress(egress)?, applied)
        };
        if applied && let Some(proof) = proof {
            vote_execution.save(task.vote_type, task.round, proof);
        }
        drop(in_flight);
        let sent = self.send_proposal_egress(egress, pbft, transport, false, || Ok(false))?;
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
}
