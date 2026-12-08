//! Drives the retained DAG proposal cursors and cleans up failed proposals.

use super::*;
use crate::dag_transaction_service::DagProposalOutcome;
use rustaxa_types::validator_signals::consensus::{DAG_MEMBERS, DAG_SKIP};
use rustaxa_types::validator_signals::{Event, capture_enabled, record};

mod completion;
mod packing;

#[derive(Debug)]
struct DagProposerStale;

impl std::fmt::Display for DagProposerStale {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        output.write_str("PRODUCTION_DAG_PROPOSER_STALE")
    }
}

impl std::error::Error for DagProposerStale {}

impl ConsensusApplicationRuntime {
    /// Drives one complete native DAG proposal attempt for one configured wallet.
    #[allow(
        clippy::too_many_arguments,
        reason = "The proposer uses independent ports for process state, signing, and publication."
    )]
    pub(super) fn drive_dag_proposer<P, S, T, E, O>(
        &self,
        generation: u64,
        wallet_index: u64,
        input: DagProposerSessionBeginInput,
        dag: &DagTransactionService,
        pbft: &PbftService,
        final_chain: &FinalChain,
        process: &P,
        signer: &S,
        transport: &T,
        execution: &E,
        observer: &O,
    ) -> Result<bool>
    where
        P: ConsensusProcessPort,
        S: ConsensusSigningPort,
        T: ConsensusTransportPort,
        E: ConsensusExecutionPort,
        O: ConsensusObserverPort,
    {
        let vrf_public_key = input.wallet_vrf_public_key;
        let (session_id, mut owner_generation) = {
            let scope = self.composition.mutation()?;
            if let ApplicationComposition::Production(source) = &self.composition {
                ensure!(
                    self.signing_identities
                        .get(wallet_index as usize)
                        .is_some_and(|identity| {
                            identity.wallet_index == wallet_index
                                && identity.address == input.proposer_address
                                && identity.vrf_public_key == input.wallet_vrf_public_key
                        }),
                    "PRODUCTION_DAG_PROPOSER_WALLET_MISMATCH"
                );
                let prior = final_chain.last_block_number_typed()?;
                let period = pbft.manager_snapshot().period;
                if prior.checked_add_distance(1).map(|next| next.as_u64()) != Some(period) {
                    DAG_SKIP.increment(8);
                    return Ok(false);
                }
                let votes = final_chain
                    .pbft_dpos_eligible_wallet_vote_counts(period, &[input.proposer_address])?
                    .context("PRODUCTION_PROPOSER_ELIGIBILITY_UNAVAILABLE")?;
                ensure!(votes.len() == 1, "PRODUCTION_PROPOSER_ELIGIBILITY_COUNT");
                if votes[0].vote_count == 0 {
                    DAG_SKIP.increment(4);
                    return Ok(false);
                }
                source.account_records(prior, &[])?;
            }
            (dag.begin_proposer_session(input)?, scope.generation())
        };
        let mutation = |generation: &mut Option<u64>| -> Result<_> {
            let scope = self.composition.mutation()?;
            if !scope.follows(*generation) {
                return Err(DagProposerStale.into());
            }
            *generation = scope.generation();
            Ok(scope)
        };
        let callback = |generation: Option<u64>| -> Result<_> {
            let scope = self.composition.callback()?;
            if scope.generation() != generation {
                return Err(DagProposerStale.into());
            }
            Ok(scope)
        };
        let mut active_vdf_job = None;
        let mut active_add = None;
        let mut proposal_outcome = None;
        let result: Result<bool> = (|| {
            let mut step = {
                let _operation = mutation(&mut owner_generation)?;
                dag.report_proposer_final_chain_facts_with_final_chain(session_id, final_chain)
            }?;
            if matches!(step.action, DagProposerSessionAction::Complete) {
                observe_pre_vdf_skip(step.reason_code);
                return Ok(step.return_value);
            }
            ensure!(
                matches!(step.action, DagProposerSessionAction::ProveVrf),
                "CONSENSUS_DAG_PROPOSER_EXPECTED_VRF"
            );
            let vrf_id = {
                let _scope = mutation(&mut owner_generation)?;
                self.next_effect_in_scope(generation)?
            };
            let vrf = {
                let request = &ConsensusVrfRequest {
                    effect_id: vrf_id,
                    wallet_index,
                    message: step.vrf_input.clone(),
                };
                let _scope = callback(owner_generation)?;
                signer.prove_vrf(request)
            }?;
            self.validate_report_in_scope(vrf_id, vrf.effect_id)?;
            ensure!(
                vrf.succeeded,
                "CONSENSUS_RUNTIME_VRF_FAILED: {}",
                vrf.error_code
            );
            step = {
                let report = DagProposerVrfReport {
                    proof: vrf.proof,
                    output: vrf.output,
                };
                let _operation = mutation(&mut owner_generation)?;
                dag.report_proposer_vrf(session_id, report)
            }?;
            if matches!(step.action, DagProposerSessionAction::Complete) {
                observe_pre_vdf_skip(step.reason_code);
                return Ok(step.return_value);
            }

            let committed_period = self.pack_dag_proposal(
                generation,
                session_id,
                &mut step,
                ConsensusRuntimeServices {
                    pbft,
                    dag,
                    final_chain,
                },
                process,
                transport,
                execution,
                &mut owner_generation,
                mutation,
                callback,
            )?;
            if matches!(step.action, DagProposerSessionAction::Complete) {
                observe_pre_vdf_skip(step.reason_code);
                return Ok(step.return_value);
            }
            ensure!(
                matches!(step.action, DagProposerSessionAction::StartVdf),
                "CONSENSUS_DAG_PROPOSER_EXPECTED_VDF"
            );
            proposal_outcome = Some(DagProposalOutcome::Failed);
            let job_id = {
                let request = NativeVdfRequest {
                    vrf_proof: step.vrf_proof.clone(),
                    vdf_message: step.vdf_message.clone(),
                    lambda_bound: step.sortition_params.vdf.lambda_bound,
                    difficulty: step.vdf_difficulty,
                };
                let _operation = mutation(&mut owner_generation)?;
                self.vdf_executor.start(request)
            }?;
            active_vdf_job = Some(job_id);
            let vdf_rlp = loop {
                let native = {
                    let _operation = mutation(&mut owner_generation)?;
                    dag.poll_proposer_vdf(session_id)
                }?;
                if matches!(native.action, DagProposerSessionAction::CancelVdf) || {
                    let _operation = callback(owner_generation)?;
                    process.stop_requested(generation)
                } {
                    let _scope = mutation(&mut owner_generation)?;
                    active_vdf_job = None;
                    self.vdf_executor.cancel(job_id)?;
                    dag.abort_proposer_session(session_id)?;
                    proposal_outcome = Some(DagProposalOutcome::Cancelled);
                    return Ok(native.return_value);
                }
                match {
                    let _operation = mutation(&mut owner_generation)?;
                    self.vdf_executor.poll(job_id)
                }? {
                    NativeVdfPollResult::Completed(vdf_rlp) => {
                        active_vdf_job = None;
                        break vdf_rlp;
                    }
                    NativeVdfPollResult::Cancelled => {
                        active_vdf_job = None;
                        bail!("CONSENSUS_DAG_VDF_UNEXPECTED_CANCELLATION");
                    }
                    NativeVdfPollResult::Pending => {}
                }
                match self.wait_for(
                    generation,
                    crate::dag::DAG_PROPOSER_VDF_POLL_INTERVAL_MS,
                    process,
                    None,
                )? {
                    RuntimeWaitOutcome::Elapsed(resumed) => owner_generation = resumed,
                    RuntimeWaitOutcome::Stopped | RuntimeWaitOutcome::StaleWork => {
                        return Err(DagProposerStale.into());
                    }
                }
            };
            step = {
                if owner_generation.is_some() {
                    use rustaxa_vdf::sortition::{
                        LEGACY_SORTITION_STATUS_VALID, decode_legacy_vdf_sortition,
                        verify_decoded_legacy_vdf_sortition,
                    };
                    let proof = decode_legacy_vdf_sortition(&vdf_rlp)?;
                    ensure!(
                        proof.vrf_proof.as_slice() == step.vrf_proof.as_slice()
                            && proof.difficulty == step.vdf_difficulty,
                        "PRODUCTION_DAG_VDF_RESULT_MISMATCH"
                    );
                    let verified = verify_decoded_legacy_vdf_sortition(
                        step.sortition_params.into(),
                        &vrf_public_key,
                        &proof,
                        &step.vrf_input,
                        &step.vdf_message,
                        step.vote_count,
                        step.max_vote_count,
                    )?;
                    ensure!(
                        verified.status == LEGACY_SORTITION_STATUS_VALID,
                        "PRODUCTION_DAG_VDF_VERIFICATION_FAILED: {}",
                        verified.status
                    );
                }
                let report = DagProposerVdfProofReport {
                    proof_ok: true,
                    vdf_rlp,
                };
                let _operation = mutation(&mut owner_generation)?;
                dag.report_proposer_vdf_proof(session_id, report)
            }?;
            if matches!(step.action, DagProposerSessionAction::StaleProofSleep) {
                match self.wait_for(
                    generation,
                    crate::dag::DAG_PROPOSER_STALE_PROOF_SLEEP_MS,
                    process,
                    None,
                )? {
                    RuntimeWaitOutcome::Elapsed(resumed) => owner_generation = resumed,
                    RuntimeWaitOutcome::Stopped | RuntimeWaitOutcome::StaleWork => {
                        return Err(DagProposerStale.into());
                    }
                }
                step = {
                    let _operation = mutation(&mut owner_generation)?;
                    dag.resume_proposer_stale_proof(session_id)
                }?;
            }
            if matches!(step.action, DagProposerSessionAction::Complete) {
                if step.has_valid_completion() {
                    proposal_outcome = Some(DagProposalOutcome::Cancelled);
                }
                return Ok(step.return_value);
            }
            ensure!(
                matches!(step.action, DagProposerSessionAction::SignBlock),
                "CONSENSUS_DAG_PROPOSER_EXPECTED_SIGN"
            );
            let signing_effect = {
                let scope = mutation(&mut owner_generation)?;
                // DAG proof waits allow network work to proceed. The proof
                // stages check the frontier again before this admission check.
                if scope.generation().is_some()
                    && (final_chain.last_block_number()? != committed_period
                        || !dag.transactions_are_proposable(&step.selected_transaction_hashes)?)
                {
                    return Err(DagProposerStale.into());
                }
                self.next_effect_in_scope(generation)?
            };
            let signature = {
                let _scope = callback(owner_generation)?;
                let report = signer.sign_digest(&ConsensusSignRequest {
                    effect_id: signing_effect,
                    wallet_index,
                    digest: step.signing_hash.0,
                })?;
                self.validate_report_in_scope(signing_effect, report.effect_id)?;
                Self::checked_signature(report)?
            };
            step = {
                let report = DagProposerSigningReport { signature };
                let _operation = mutation(&mut owner_generation)?;
                dag.report_proposer_signing(session_id, report)
            }?;
            ensure!(
                matches!(step.action, DagProposerSessionAction::AddBlock),
                "CONSENSUS_DAG_PROPOSER_EXPECTED_ADD"
            );
            let signed = step
                .signed_intent
                .take()
                .context("CONSENSUS_DAG_SIGNED_INTENT_MISSING")?;
            DAG_MEMBERS.observe_value(2, step.selected_transactions.len() as u64);
            if capture_enabled() {
                for transaction in &step.selected_transactions {
                    if transaction.hash.0[0] < 16 {
                        record(|| {
                            Event::new("dag", "transaction_included")
                                .sampled()
                                .number("period", step.proposal_period)
                                .digest("dag_block", signed.block_hash.0)
                                .digest("transaction", transaction.hash.0)
                        });
                    }
                }
            }
            let transactions = step
                .selected_transactions
                .drain(..)
                .map(|value| DagAddBlockTransactionPayload {
                    hash: value.hash,
                    transaction_rlp: value.transaction_rlp,
                })
                .collect();
            let (emit_verified, gossip) = {
                let _scope = mutation(&mut owner_generation)?;
                let prepared = dag.prepare_add_block(DagAddBlockPrepareRequest {
                    expected_hash: signed.block_hash,
                    block_rlp: signed.block_rlp.clone(),
                    validate_hash: true,
                    save: true,
                    proposed: true,
                    transactions,
                })?;
                let (add, emit_verified, gossip) = if prepared.cursor_id == 0 {
                    (
                        DagProposerAddBlockReport {
                            accepted: prepared.accepted,
                            duplicate: prepared.duplicate,
                            expired: prepared.expired,
                            missing_references: prepared.missing_references,
                        },
                        false,
                        false,
                    )
                } else {
                    active_add = Some(prepared.cursor_id);
                    let accounts = self.load_account_facts(
                        prepared
                            .account_requests
                            .iter()
                            .map(|value| value.sender.0)
                            .collect(),
                        final_chain,
                    )?;
                    let commit = dag.complete_add_block(DagAddBlockCompletion {
                        cursor_id: prepared.cursor_id,
                        account_nonce_facts: accounts
                            .accounts
                            .into_iter()
                            .enumerate()
                            .map(|(idx, value)| {
                                use crate::consensus_application::production_application::bounded_account_integer;
                                Ok(DagAddBlockAccountNonceFact {
                                    input_index: idx as u64,
                                    account_nonce: bounded_account_integer(&value.nonce)?,
                                })
                            })
                            .collect::<Result<_>>()?,
                    })?;
                    active_add = None;
                    (
                        DagProposerAddBlockReport {
                            accepted: commit.accepted,
                            duplicate: false,
                            expired: false,
                            missing_references: Vec::new(),
                        },
                        commit.emit_verified,
                        commit.gossip && commit.accepted,
                    )
                };
                proposal_outcome = Some(if add.accepted && !add.duplicate {
                    DagProposalOutcome::Accepted
                } else {
                    DagProposalOutcome::Rejected
                });
                step = dag.report_proposer_add_block(session_id, add)?;
                (emit_verified, gossip)
            };
            if emit_verified {
                let effect_id = {
                    let _scope = mutation(&mut owner_generation)?;
                    self.next_effect_in_scope(generation)?
                };
                let _scope = callback(owner_generation)?;
                if let Ok(report) = observer.observe(&ConsensusObservationRequest {
                    effect_id,
                    kind: 2,
                    period: 0,
                    hash: signed.block_hash.0,
                    canonical_rlp: signed.block_rlp.clone(),
                }) {
                    self.validate_report_in_scope(effect_id, report.effect_id)?;
                }
            }
            if gossip {
                let effect_id = {
                    let _scope = mutation(&mut owner_generation)?;
                    self.next_effect_in_scope(generation)?
                };
                let request = GossipDagBlockRequest {
                    effect_id,
                    block_hash: signed.block_hash.0,
                    block_rlp: signed.block_rlp,
                };
                if let Some(egress_generation) = owner_generation {
                    self.send_persisted_proposal(
                        egress_generation,
                        vec![ProposalEgressPacket::Dag(request)],
                        pbft,
                        transport,
                        false,
                    )?;
                } else if let Ok(report) = transport.gossip_dag_block(&request) {
                    self.validate_report_in_scope(effect_id, report.effect_id)?;
                }
            }
            ensure!(
                matches!(step.action, DagProposerSessionAction::Complete),
                "CONSENSUS_DAG_PROPOSER_NOT_COMPLETE"
            );
            Ok(step.return_value)
        })();
        self.finish_dag_proposer_attempt(
            dag,
            session_id,
            active_vdf_job,
            active_add,
            proposal_outcome,
            result,
        )
    }
}

fn observe_pre_vdf_skip(reason: u32) {
    if let Some(index) = match reason {
        1..=16 => Some(reason as usize - 1),
        24 => Some(16),
        _ => None,
    } {
        DAG_SKIP.increment(index);
    }
}
