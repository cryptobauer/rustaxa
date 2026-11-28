//! Validates and processes queued periods and their slashing effects.

use super::*;

/// Exact external leaves used by native synced-block processing.
///
/// Implementations may perform only the named process, transport, signing /
/// transaction-submission, and FinalChain execution operations. All admission,
/// ordering, persistence, and finalization decisions remain in Rust.
pub trait PbftProcessSyncedLeaves {
    fn wait_for_finalization(&self) -> Result<()>;
    fn report_malicious_peer(&self, peer_id: [u8; 64]) -> Result<()>;
    /// Signs one exact native transaction digest while retaining private-key custody.
    fn sign_digest(&self, wallet_index: usize, digest: [u8; 32]) -> Result<Vec<u8>>;
}

/// Terminal result of one complete native sync-queue drain.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PbftProcessSyncedBlocksOutcome {
    pub processed_entries: u64,
    pub finalized_entries: u64,
    pub rejected_entries: u64,
    pub syncing_period: u64,
}

pub(super) const fn classify_sync_reward_failure(
    block_period: u64,
    reward_cursor_period: u64,
) -> PbftSyncIngressAction {
    if block_period <= reward_cursor_period {
        PbftSyncIngressAction::StopSyncing
    } else {
        PbftSyncIngressAction::Malicious
    }
}

impl PbftService {
    pub(super) fn pillar_votes_required_for_period(&self, period: u64) -> bool {
        let first = if self.ficus_activation_period == 0 {
            self.pillar_blocks_interval
        } else {
            self.ficus_activation_period
        };
        self.ficus_activation_period != u64::MAX
            && period >= first
            && period % self.pillar_blocks_interval == 1
    }

    pub(crate) fn submit_synced_slashing_transaction<L: PbftProcessSyncedLeaves, G>(
        &self,
        effect: &SlashingTransactionEffect,
        dag_transaction: &DagTransactionService,
        final_chain: &FinalChain,
        signing_identities: &[SlashingSubmitterIdentity],
        leaves: &L,
        mutation: impl Fn() -> Result<G>,
    ) -> Result<bool> {
        let identity = signing_identities
            .iter()
            .find(|identity| identity.wallet_index == effect.wallet_index)
            .context("PBFT_PROCESS_SYNCED_SLASHING_SIGNER_MISSING")?;
        let account_nonce = identity.nonce;
        ensure!(
            account_nonce == effect.nonce,
            "PBFT_PROCESS_SYNCED_SLASHING_NONCE_CHANGED"
        );

        let gas_price = U256::from_big_endian(&dag_transaction.transaction_gas_price_bid()?);
        let chain_id = self.process_synced_policy.chain_id;
        let mut unsigned = RlpStream::new_list(if chain_id == 0 { 6 } else { 9 });
        unsigned.append(&effect.nonce);
        unsigned.append(&gas_price);
        unsigned.append(&effect.gas_limit);
        unsigned.append(&H160::from(effect.contract_address));
        unsigned.append(&effect.value);
        unsigned.append(&effect.call_data);
        if chain_id != 0 {
            unsigned.append(&U256::from(chain_id));
            unsigned.append(&U256::zero());
            unsigned.append(&U256::zero());
        }
        let mut digest = [0_u8; 32];
        let mut hasher = Keccak::v256();
        hasher.update(&unsigned.out());
        hasher.finalize(&mut digest);

        let signature = leaves.sign_digest(effect.wallet_index, digest)?;
        ensure!(
            signature.len() == 65 && signature[64] <= 3,
            "PBFT_PROCESS_SYNCED_SLASHING_SIGNATURE_INVALID"
        );
        let mut signed = RlpStream::new_list(9);
        signed.append(&effect.nonce);
        signed.append(&gas_price);
        signed.append(&effect.gas_limit);
        signed.append(&H160::from(effect.contract_address));
        signed.append(&effect.value);
        signed.append(&effect.call_data);
        let v = legacy_slashing_signature_v(chain_id, signature[64])?;
        signed.append(&U256::from(v));
        signed.append(&U256::from_big_endian(&signature[..32]));
        signed.append(&U256::from_big_endian(&signature[32..64]));
        let transaction_rlp = signed.out().to_vec();
        let envelope = LegacyTransactionEnvelope::decode(&transaction_rlp).map_err(|error| {
            anyhow!("PBFT_PROCESS_SYNCED_SLASHING_TRANSACTION_DECODE: {error:#}")
        })?;
        ensure!(
            envelope.signature_valid && envelope.sender == Some(H160::from(identity.address)),
            "PBFT_PROCESS_SYNCED_SLASHING_SIGNER_MISMATCH"
        );

        let _operation = mutation()?;
        let finalized_period = final_chain
            .transaction_location(envelope.hash.0)?
            .map(|location| {
                Rlp::new(&location)
                    .val_at::<u64>(0)
                    .context("PBFT_PROCESS_SYNCED_SLASHING_FINALIZED_PERIOD")
            })
            .transpose()?;
        let report = dag_transaction.transaction_execute_admission(
            TransactionServiceValidatedAdmissionFact {
                tx_hash: envelope.hash,
                transaction_nonce: envelope.nonce,
                transaction_cost: envelope.cost()?,
                gas_limit: envelope.gas,
                proposal_dag_gas_limit: dag_transaction.transaction_proposal_dag_gas_limit()?,
                insert_non_proposable: false,
            },
            TransactionServiceFinalChainAdmissionFact {
                account_found: true,
                account_nonce,
                account_balance: identity.balance,
                finalized_period,
            },
            TransactionQueueEntry {
                hash: envelope.hash,
                sender: envelope
                    .sender
                    .context("PBFT_PROCESS_SYNCED_SLASHING_SENDER")?,
                nonce: envelope.nonce,
                gas_price: envelope.gas_price,
                gas: envelope.gas,
                data_size: envelope.data.len() as u64,
                rlp: transaction_rlp,
                last_block_number: final_chain.last_block_number()?,
            },
        )?;
        Ok(report.insert_status == TransactionManagerInsertTransactionStatus::Accepted)
    }

    pub(crate) fn admit_synced_period<L, S, G>(
        &self,
        popped: PeriodDataQueuePopPlan,
        dag_transaction: &DagTransactionService,
        final_chain: &FinalChain,
        resolve_slashing_submitters: &mut S,
        leaves: &L,
        mutation: impl Fn() -> Result<G>,
    ) -> Result<Option<PbftAcceptedSyncedPeriod>>
    where
        L: PbftProcessSyncedLeaves,
        S: FnMut() -> Result<Vec<SlashingSubmitterIdentity>>,
    {
        let mut operation = mutation()?;
        let chain = self.chain.head();
        let block_in_chain = self.chain.block_exists(popped.block_hash)?;
        let pillar_votes_required = self.pillar_votes_required_for_period(popped.entry_period);
        let extra_data_required = self.ficus_activation_period != u64::MAX
            && popped.entry_period >= self.ficus_activation_period;
        ensure!(
            self.begin_pbft_sync_admission(crate::pbft::sync::PbftSyncAdmissionInitialFact {
                block_period: popped.entry_period,
                block_prev_hash: popped.prev_block_hash,
                chain_last_hash: chain.last_pbft_block_hash,
                chain_last_period: chain.size,
                block_in_chain,
                candidate_final_chain_hash: popped.final_chain_hash,
                reward_vote_hashes: popped.reward_vote_hashes.clone(),
                dag_transaction_hashes: popped.dag_transaction_hashes.clone(),
                period_data_transaction_hashes: popped.period_data_transaction_hashes.clone(),
                extra_data_required,
                extra_data_present: popped.extra_data_present,
                extra_data_pillar_block_hash_present: popped.extra_data_pillar_block_hash_present,
                pillar_votes_required,
                pillar_votes_present: popped.pillar_votes_present,
                previous_cert_votes_present: popped.previous_cert_votes_present,
                previous_cert_first_vote_has_weight: popped.previous_cert_first_vote_has_weight,
            }),
            "PBFT_PROCESS_SYNCED_ADMISSION_NOT_READY"
        );

        let mut step = self
            .pbft_sync_admission_next()
            .context("PBFT_PROCESS_SYNCED_ADMISSION_MISSING")?;
        let mut current_cert_vote_rlps = Vec::new();
        while step.has_check {
            step = match step.next_check {
                crate::pbft::sync::PbftSyncProcessRuntimeNextCheck::ValidateFinalChainHash => {
                    let (next, _reward_votes, _validation) = self
                        .validate_pbft_sync_admission_final_chain_hash(final_chain)
                        .context("PBFT_PROCESS_SYNCED_FINAL_CHAIN_REPORT_STALE")?;
                    next
                }
                crate::pbft::sync::PbftSyncProcessRuntimeNextCheck::ValidateCertVotes => {
                    let resolved_submitters = std::cell::RefCell::new(None);
                    let mut cached_submitters = || {
                        let mut cached = resolved_submitters.borrow_mut();
                        if cached.is_none() {
                            *cached = Some(resolve_slashing_submitters()?);
                        }
                        Ok(cached
                            .as_ref()
                            .expect("resolved submitters must be cached")
                            .clone())
                    };
                    let mut cert = self.begin_pbft_sync_cert_bundle(
                        final_chain,
                        popped.entry_period,
                        popped.block_hash,
                        popped.cert_vote_rlps.clone(),
                        &mut cached_submitters,
                    )?;
                    while cert.action == PbftSyncCertBundleAction::AwaitingSlashing {
                        let effect = cert
                            .slashing_transaction_effect
                            .as_ref()
                            .context("PBFT_PROCESS_SYNCED_SLASHING_EFFECT_MISSING")?;
                        drop(operation);
                        let inserted = {
                            let cached = resolved_submitters.borrow();
                            self.submit_synced_slashing_transaction(
                                effect,
                                dag_transaction,
                                final_chain,
                                cached
                                    .as_deref()
                                    .context("PBFT_PROCESS_SYNCED_SLASHING_SUBMITTERS_MISSING")?,
                                leaves,
                                &mutation,
                            )
                        };
                        operation = match mutation() {
                            Ok(operation) => operation,
                            Err(error) => {
                                self.abort_pbft_sync_cert_bundle(cert.session_id)?;
                                return Err(error);
                            }
                        };
                        let inserted = match inserted {
                            Ok(inserted) => inserted,
                            Err(error) => {
                                self.abort_pbft_sync_cert_bundle(cert.session_id)?;
                                return Err(error);
                            }
                        };
                        cert = self.report_pbft_sync_cert_bundle_slashing(
                            cert.session_id,
                            cert.effect_id,
                            effect.proof_hash,
                            inserted,
                            &mut cached_submitters,
                        )?;
                    }
                    let accepted = cert.action == PbftSyncCertBundleAction::Accepted;
                    if accepted {
                        current_cert_vote_rlps = cert.weighted_vote_rlps;
                    }
                    self.report_pbft_sync_admission_status(
                        step.cursor,
                        step.next_check,
                        crate::pbft::sync::PbftSyncRuntimeFinalChainHashStatus::NotChecked,
                        if accepted {
                            crate::pbft::sync::PbftSyncFactStatus::Valid
                        } else {
                            crate::pbft::sync::PbftSyncFactStatus::Invalid
                        },
                    )
                    .context("PBFT_PROCESS_SYNCED_CERT_REPORT_STALE")?
                }
                crate::pbft::sync::PbftSyncProcessRuntimeNextCheck::CheckTransactions => self
                    .validate_pbft_sync_admission_transactions(
                        dag_transaction,
                        final_chain,
                        popped.period_data_transaction_identities.clone(),
                    )
                    .context("PBFT_PROCESS_SYNCED_TRANSACTION_REPORT_STALE")?,
                crate::pbft::sync::PbftSyncProcessRuntimeNextCheck::ValidatePillarVotes => self
                    .validate_pbft_sync_admission_pillar_votes(
                        final_chain,
                        popped
                            .pillar_vote_rlps
                            .iter()
                            .cloned()
                            .map(|vote_rlp| PillarVoteRlpPayload { vote_rlp })
                            .collect(),
                    )
                    .context("PBFT_PROCESS_SYNCED_PILLAR_REPORT_STALE")?,
                crate::pbft::sync::PbftSyncProcessRuntimeNextCheck::CheckRewardVotes
                | crate::pbft::sync::PbftSyncProcessRuntimeNextCheck::None => {
                    self.abort_pbft_sync_admission();
                    bail!("PBFT_PROCESS_SYNCED_UNEXPECTED_ADMISSION_CHECK")
                }
            };
        }

        if step.plan.wait_for_finalization {
            drop(operation);
            leaves.wait_for_finalization()?;
            operation = mutation()?;
        }
        if step.plan.clear_sync_queue {
            self.clear_period_data_queue();
        }
        drop(operation);
        if step.plan.report_malicious_peer {
            leaves.report_malicious_peer(popped.source_peer_id)?;
        }
        if !step.can_continue {
            bail!(
                "PBFT_PROCESS_SYNCED_ADMISSION_CONTRACT: {}",
                step.error_code
            );
        }
        Ok(step
            .plan
            .accept_period_data
            .then_some(PbftAcceptedSyncedPeriod {
                period_data_rlp: popped.period_data_rlp,
                current_cert_vote_rlps,
            }))
    }

    /// Drains all currently processable synced periods through native
    /// admission and an in-crate application-finalization task.
    pub(crate) fn process_synced_pbft_blocks<L, S, F>(
        &self,
        dag_transaction: &DagTransactionService,
        final_chain: &FinalChain,
        mut resolve_slashing_submitters: S,
        leaves: &L,
        mut finalize: F,
    ) -> Result<PbftProcessSyncedBlocksOutcome>
    where
        L: PbftProcessSyncedLeaves,
        S: FnMut() -> Result<Vec<SlashingSubmitterIdentity>>,
        F: FnMut(PbftAcceptedSyncedPeriod) -> Result<bool>,
    {
        self.begin_pbft_sync_queue_drain();
        let mut accepted = None;
        let mut processed_entries = 0_u64;
        let mut finalized_entries = 0_u64;
        let mut rejected_entries = 0_u64;
        loop {
            let step = self
                .pbft_sync_queue_drain_next()
                .context("PBFT_PROCESS_SYNCED_QUEUE_DRAIN_NOT_READY")?;
            match step.action {
                crate::pbft::sync::PbftSyncQueueDrainAction::Stop => break,
                crate::pbft::sync::PbftSyncQueueDrainAction::PopAndProcess => {
                    let popped = self.pop_period_data_queue()?;
                    processed_entries = processed_entries.saturating_add(1);
                    accepted = self.admit_synced_period(
                        popped,
                        dag_transaction,
                        final_chain,
                        &mut resolve_slashing_submitters,
                        leaves,
                        || Ok(()),
                    )?;
                    rejected_entries =
                        rejected_entries.saturating_add(u64::from(accepted.is_none()));
                    let report = self
                        .report_pbft_sync_queue_drain(PbftSyncQueueDrainReport {
                            action: step.action,
                            success: true,
                            accepted_period_data: accepted.is_some(),
                        })
                        .context("PBFT_PROCESS_SYNCED_QUEUE_POP_REPORT_MISSING")?;
                    ensure!(report.can_continue, "{}", report.error_code);
                }
                crate::pbft::sync::PbftSyncQueueDrainAction::PushAccepted => {
                    let period = accepted
                        .take()
                        .context("PBFT_PROCESS_SYNCED_ACCEPTED_PERIOD_MISSING")?;
                    let pushed = finalize(period)?;
                    finalized_entries = finalized_entries.saturating_add(u64::from(pushed));
                    rejected_entries = rejected_entries.saturating_add(u64::from(!pushed));
                    let report = self
                        .report_pbft_sync_queue_drain(PbftSyncQueueDrainReport {
                            action: step.action,
                            success: pushed,
                            accepted_period_data: false,
                        })
                        .context("PBFT_PROCESS_SYNCED_QUEUE_PUSH_REPORT_MISSING")?;
                    if !report.can_continue {
                        break;
                    }
                }
                crate::pbft::sync::PbftSyncQueueDrainAction::UpdateSyncState => {
                    let snapshot = self.period_data_queue_snapshot()?;
                    self.network
                        .update_pbft_sync_period(snapshot.syncing_period)
                        .context("PBFT_PROCESS_SYNCED_UPDATE_NETWORK_SYNC_PERIOD_FAILED")?;
                    let report = self
                        .report_pbft_sync_queue_drain(PbftSyncQueueDrainReport {
                            action: step.action,
                            success: true,
                            accepted_period_data: false,
                        })
                        .context("PBFT_PROCESS_SYNCED_QUEUE_SYNC_REPORT_MISSING")?;
                    ensure!(report.can_continue, "{}", report.error_code);
                }
                crate::pbft::sync::PbftSyncQueueDrainAction::CleanOldData => {
                    unreachable!("native queue drain consumes cleanup internally")
                }
                crate::pbft::sync::PbftSyncQueueDrainAction::ContractError => {
                    bail!("PBFT_PROCESS_SYNCED_QUEUE_CONTRACT: {}", step.error_code)
                }
            }
        }
        let syncing_period = self.period_data_queue_snapshot()?.syncing_period;
        Ok(PbftProcessSyncedBlocksOutcome {
            processed_entries,
            finalized_entries,
            rejected_entries,
            syncing_period,
        })
    }
}
