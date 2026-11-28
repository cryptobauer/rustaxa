//! Drives the retained DAG proposal cursors and cleans up failed proposals.

use super::*;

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
    #[allow(clippy::too_many_arguments)]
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
                if prior.checked_add_distance(1).map(|next| next.as_u64())
                    != Some(pbft.manager_snapshot().period)
                {
                    return Ok(false);
                }
                let period = pbft.manager_snapshot().period;
                let votes = final_chain
                    .pbft_dpos_eligible_wallet_vote_counts(period, &[input.proposer_address])?
                    .context("PRODUCTION_PROPOSER_ELIGIBILITY_UNAVAILABLE")?;
                ensure!(votes.len() == 1, "PRODUCTION_PROPOSER_ELIGIBILITY_COUNT");
                if votes[0].vote_count == 0 {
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
        let result: Result<bool> = (|| {
            let mut step = {
                let __scope_arg_0_1 = final_chain;
                let __scope_arg_0_0 = session_id;
                let _operation = mutation(&mut owner_generation)?;
                dag.report_proposer_final_chain_facts_with_final_chain(
                    __scope_arg_0_0,
                    __scope_arg_0_1,
                )
            }?;
            if matches!(step.action, DagProposerSessionAction::Complete) {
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
                let __scope_arg_0_0 = &ConsensusVrfRequest {
                    effect_id: vrf_id,
                    wallet_index,
                    message: step.vrf_input.clone(),
                };
                let _scope = callback(owner_generation)?;
                signer.prove_vrf(__scope_arg_0_0)
            }?;
            self.validate_report_in_scope(vrf_id, vrf.effect_id)?;
            ensure!(
                vrf.succeeded,
                "CONSENSUS_RUNTIME_VRF_FAILED: {}",
                vrf.error_code
            );
            step = {
                let __scope_arg_0_1 = DagProposerVrfReport {
                    proof: vrf.proof,
                    output: vrf.output,
                };
                let __scope_arg_0_0 = session_id;
                let _operation = mutation(&mut owner_generation)?;
                dag.report_proposer_vrf(__scope_arg_0_0, __scope_arg_0_1)
            }?;
            if matches!(step.action, DagProposerSessionAction::Complete) {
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
                &mutation,
                &callback,
            )?;
            if matches!(step.action, DagProposerSessionAction::Complete) {
                return Ok(step.return_value);
            }
            ensure!(
                matches!(step.action, DagProposerSessionAction::StartVdf),
                "CONSENSUS_DAG_PROPOSER_EXPECTED_VDF"
            );
            let job_id = {
                let __scope_arg_0_0 = NativeVdfRequest {
                    vrf_proof: step.vrf_proof.clone(),
                    vdf_message: step.vdf_message.clone(),
                    lambda_bound: step.sortition_params.vdf.lambda_bound,
                    difficulty: step.vdf_difficulty,
                };
                let _operation = mutation(&mut owner_generation)?;
                self.vdf_executor.start(__scope_arg_0_0)
            }?;
            active_vdf_job = Some(job_id);
            let vdf_rlp = loop {
                let native = {
                    let __scope_arg_0_0 = session_id;
                    let _operation = mutation(&mut owner_generation)?;
                    dag.poll_proposer_vdf(__scope_arg_0_0)
                }?;
                if matches!(native.action, DagProposerSessionAction::CancelVdf) || {
                    let __scope_arg_0_0 = generation;
                    let _operation = callback(owner_generation)?;
                    process.stop_requested(__scope_arg_0_0)
                } {
                    let _scope = mutation(&mut owner_generation)?;
                    active_vdf_job = None;
                    self.vdf_executor.cancel(job_id)?;
                    dag.abort_proposer_session(session_id)?;
                    return Ok(native.return_value);
                }
                match {
                    let __scope_arg_0_0 = job_id;
                    let _operation = mutation(&mut owner_generation)?;
                    self.vdf_executor.poll(__scope_arg_0_0)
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
                        LEGACY_SORTITION_STATUS_VALID, LegacySortitionParams,
                        decode_legacy_vdf_sortition, verify_legacy_vdf_sortition,
                    };
                    let proof = decode_legacy_vdf_sortition(&vdf_rlp)?;
                    ensure!(
                        proof.vrf_proof.as_slice() == step.vrf_proof.as_slice()
                            && proof.difficulty == step.vdf_difficulty,
                        "PRODUCTION_DAG_VDF_RESULT_MISMATCH"
                    );
                    let params = step.sortition_params;
                    let verified = verify_legacy_vdf_sortition(
                        LegacySortitionParams {
                            vrf_threshold_upper: params.vrf.threshold_upper,
                            vdf_difficulty_min: params.vdf.difficulty_min,
                            vdf_difficulty_max: params.vdf.difficulty_max,
                            vdf_difficulty_stale: params.vdf.difficulty_stale,
                            vdf_lambda_bound: params.vdf.lambda_bound,
                        },
                        &vrf_public_key,
                        &vdf_rlp,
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
                let __scope_arg_0_1 = DagProposerVdfProofReport {
                    proof_ok: true,
                    vdf_rlp,
                };
                let __scope_arg_0_0 = session_id;
                let _operation = mutation(&mut owner_generation)?;
                dag.report_proposer_vdf_proof(__scope_arg_0_0, __scope_arg_0_1)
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
                    let __scope_arg_0_0 = session_id;
                    let _operation = mutation(&mut owner_generation)?;
                    dag.resume_proposer_stale_proof(__scope_arg_0_0)
                }?;
            }
            if matches!(step.action, DagProposerSessionAction::Complete) {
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
                let __scope_arg_0_1 = DagProposerSigningReport { signature };
                let __scope_arg_0_0 = session_id;
                let _operation = mutation(&mut owner_generation)?;
                dag.report_proposer_signing(__scope_arg_0_0, __scope_arg_0_1)
            }?;
            ensure!(
                matches!(step.action, DagProposerSessionAction::AddBlock),
                "CONSENSUS_DAG_PROPOSER_EXPECTED_ADD"
            );
            let signed = step
                .signed_intent
                .clone()
                .context("CONSENSUS_DAG_SIGNED_INTENT_MISSING")?;
            let transactions = step
                .selected_transactions
                .iter()
                .map(|value| DagAddBlockTransactionPayload {
                    hash: value.hash,
                    transaction_rlp: value.transaction_rlp.clone(),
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
        let Err(error) = result else {
            return result;
        };
        let vdf = active_vdf_job
            .map(|job_id| self.vdf_executor.cancel(job_id))
            .transpose();
        let cleanup = (|| {
            let _scope = self.composition.mutation()?;
            let add = active_add
                .map(|cursor_id| dag.abort_add_block(cursor_id))
                .transpose();
            let session = dag.abort_proposer_session(session_id);
            vdf?;
            add?;
            session?;
            Ok::<_, anyhow::Error>(())
        })();
        if let Err(cleanup_error) = cleanup {
            return Err(error.context(format!("CONSENSUS_DAG_PROPOSER_CLEANUP: {cleanup_error}")));
        }
        if error.is::<DagProposerStale>() {
            return Ok(false);
        }
        Err(error)
    }
}
