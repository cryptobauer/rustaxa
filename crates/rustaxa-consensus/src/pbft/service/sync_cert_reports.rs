//! Applies ordered certificate admission reports and slashing effects.

use super::*;

impl PbftService {
    /// Reports the exact external slashing effect requested by a current-cert
    /// session and resumes admission. Duplicate identical reports return the
    /// cached next step; stale or mismatched reports leave the pending effect
    /// unchanged.
    pub fn report_pbft_sync_cert_bundle_slashing<S>(
        &self,
        session_id: u64,
        effect_id: u64,
        proof_hash: H256,
        transaction_inserted: bool,
        mut resolve_slashing_submitters: S,
    ) -> Result<PbftSyncCertBundleStep>
    where
        S: FnMut() -> Result<Vec<SlashingSubmitterIdentity>>,
    {
        let mut runtime = self
            .sync_cert_bundle
            .lock()
            .map_err(|_| anyhow::anyhow!("PBFT_SYNC_CERT_BUNDLE_LOCK_POISONED"))?;
        if let Some(ack) = runtime.last_report.as_ref()
            && ack.session_id == session_id
            && ack.effect_id == effect_id
            && ack.proof_hash == proof_hash
            && ack.transaction_inserted == transaction_inserted
        {
            if let Some(step) = ack.step.as_ref() {
                return Ok(step.clone());
            }
            drop(runtime);
            return self.advance_and_cache_pbft_sync_cert_bundle_report(
                session_id,
                effect_id,
                proof_hash,
                transaction_inserted,
                &mut resolve_slashing_submitters,
            );
        }
        let mut session = runtime
            .active
            .take()
            .ok_or_else(|| anyhow::anyhow!("PBFT_SYNC_CERT_BUNDLE_REPORT_MISMATCH"))?;
        let matches = session.session_id == session_id
            && session
                .pending_slashing
                .as_ref()
                .is_some_and(|(pending_id, effect)| {
                    *pending_id == effect_id && effect.proof_hash == proof_hash
                });
        if !matches {
            runtime.active = Some(session);
            anyhow::bail!("PBFT_SYNC_CERT_BUNDLE_REPORT_MISMATCH");
        }
        if let Err(error) = self
            .report_verified_vote_slashing_transaction_submission(proof_hash, transaction_inserted)
        {
            runtime.active = Some(session);
            return Err(error);
        }
        session.pending_slashing = None;
        runtime.active = Some(session);
        runtime.last_report = Some(PbftSyncCertBundleReportAck {
            session_id,
            effect_id,
            proof_hash,
            transaction_inserted,
            step: None,
        });
        drop(runtime);
        self.advance_and_cache_pbft_sync_cert_bundle_report(
            session_id,
            effect_id,
            proof_hash,
            transaction_inserted,
            &mut resolve_slashing_submitters,
        )
    }

    /// Clears only the named active current-certificate session.
    ///
    /// This is the exception-unwind boundary for the external signing and
    /// transaction executor. A stale session identifier is a no-op and cannot
    /// clear a newer admission attempt.
    pub fn abort_pbft_sync_cert_bundle(&self, session_id: u64) -> Result<bool> {
        let mut runtime = self
            .sync_cert_bundle
            .lock()
            .map_err(|_| anyhow::anyhow!("PBFT_SYNC_CERT_BUNDLE_LOCK_POISONED"))?;
        let matches = runtime
            .active
            .as_ref()
            .is_some_and(|session| session.session_id == session_id);
        if matches {
            runtime.active = None;
        }
        if runtime
            .last_report
            .as_ref()
            .is_some_and(|ack| ack.session_id == session_id)
        {
            runtime.last_report = None;
        }
        Ok(matches)
    }

    fn advance_and_cache_pbft_sync_cert_bundle_report<S>(
        &self,
        session_id: u64,
        effect_id: u64,
        proof_hash: H256,
        transaction_inserted: bool,
        resolve_slashing_submitters: &mut S,
    ) -> Result<PbftSyncCertBundleStep>
    where
        S: FnMut() -> Result<Vec<SlashingSubmitterIdentity>>,
    {
        let step = self.advance_pbft_sync_cert_bundle(resolve_slashing_submitters)?;
        let mut runtime = self
            .sync_cert_bundle
            .lock()
            .map_err(|_| anyhow::anyhow!("PBFT_SYNC_CERT_BUNDLE_LOCK_POISONED"))?;
        let ack = runtime
            .last_report
            .as_mut()
            .filter(|ack| {
                ack.session_id == session_id
                    && ack.effect_id == effect_id
                    && ack.proof_hash == proof_hash
                    && ack.transaction_inserted == transaction_inserted
            })
            .ok_or_else(|| anyhow::anyhow!("PBFT_SYNC_CERT_BUNDLE_REPORT_ACK_LOST"))?;
        ack.step = Some(step.clone());
        Ok(step)
    }

    pub(super) fn sync_cert_terminal_step(
        session_id: u64,
        validation: PbftSyncCertVoteBundleValidation,
        weighted_vote_rlps: Vec<Vec<u8>>,
        error_code: Option<String>,
    ) -> PbftSyncCertBundleStep {
        PbftSyncCertBundleStep {
            action: if validation.valid {
                PbftSyncCertBundleAction::Accepted
            } else {
                PbftSyncCertBundleAction::Rejected
            },
            session_id,
            effect_id: 0,
            status: validation.status,
            total_weight: validation.total_weight,
            two_t_plus_one: validation.two_t_plus_one,
            first_bad_vote_hash: validation.first_bad_vote_hash,
            error_code: error_code
                .unwrap_or_else(|| sync_cert_bundle_error_code(validation.status).to_owned()),
            weighted_vote_rlps: if validation.valid {
                weighted_vote_rlps
            } else {
                Vec::new()
            },
            slashing_transaction_effect: None,
        }
    }

    pub(super) fn advance_pbft_sync_cert_bundle<S>(
        &self,
        resolve_slashing_submitters: &mut S,
    ) -> Result<PbftSyncCertBundleStep>
    where
        S: FnMut() -> Result<Vec<SlashingSubmitterIdentity>>,
    {
        let mut runtime = self
            .sync_cert_bundle
            .lock()
            .map_err(|_| anyhow::anyhow!("PBFT_SYNC_CERT_BUNDLE_LOCK_POISONED"))?;
        let mut session = runtime
            .active
            .take()
            .ok_or_else(|| anyhow::anyhow!("PBFT_SYNC_CERT_BUNDLE_NO_SESSION"))?;
        if let Some((effect_id, effect)) = session.pending_slashing.as_ref() {
            let step = PbftSyncCertBundleStep {
                action: PbftSyncCertBundleAction::AwaitingSlashing,
                session_id: session.session_id,
                effect_id: *effect_id,
                status: PbftSyncCertVoteBundleStatus::Accepted,
                total_weight: session.total_weight,
                two_t_plus_one: session.threshold.unwrap_or(0),
                first_bad_vote_hash: H256::zero(),
                error_code: String::new(),
                weighted_vote_rlps: Vec::new(),
                slashing_transaction_effect: Some(effect.clone()),
            };
            runtime.active = Some(session);
            return Ok(step);
        }

        while session.next_vote < session.canonical_vote_rlps.len() {
            let index = session.next_vote;
            let canonical = session.canonical_vote_rlps[index].clone();
            let validation = session.validations[index].clone();
            let result = match self.admit_validated_vote_with_slashing_resolver(
                &canonical,
                &validation,
                PbftVoteEventFactFlags {
                    vote_already_known: false,
                    carries_proposed_block: true,
                    valid_stale_reward_vote: false,
                },
                PbftVoteProgressContext {
                    current_period: session.manager_period,
                    current_round: session.manager_round,
                    max_future_period_delta: u64::MAX,
                    two_t_plus_one_threshold: session.threshold,
                    require_proposed_block_sidecar: false,
                    slashing_enabled: true,
                },
                None,
                || {
                    resolve_slashing_submitters().map(|identities| {
                        identities
                            .into_iter()
                            .map(|identity| SlashingSubmitterFact {
                                wallet_index: identity.wallet_index,
                                nonce: identity.nonce,
                                balance: identity.balance,
                            })
                            .collect()
                    })
                },
            ) {
                Ok(result) => result,
                Err(error) => {
                    runtime.active = Some(session);
                    return Err(error);
                }
            };
            if result.transaction.persistence_status == PbftVoteAdmissionPersistenceStatus::Rejected
            {
                let step = Self::sync_cert_terminal_step(
                    session.session_id,
                    PbftSyncCertVoteBundleValidation {
                        valid: false,
                        status: PbftSyncCertVoteBundleStatus::LiveVoteInvalid,
                        total_weight: session.total_weight,
                        two_t_plus_one: session.threshold.unwrap_or(0),
                        first_bad_vote_hash: result.validation.vote_hash,
                    },
                    Vec::new(),
                    Some(format!(
                        "PBFT_SYNC_CERT_BUNDLE_PERSISTENCE_REJECTED: {}",
                        result.transaction.persistence_error_code
                    )),
                );
                return Ok(step);
            }
            if !result.validation.accepted || !result.validation.weight_calculated {
                return Ok(Self::sync_cert_terminal_step(
                    session.session_id,
                    PbftSyncCertVoteBundleValidation {
                        valid: false,
                        status: PbftSyncCertVoteBundleStatus::LiveVoteInvalid,
                        total_weight: session.total_weight,
                        two_t_plus_one: session.threshold.unwrap_or(0),
                        first_bad_vote_hash: result.validation.vote_hash,
                    },
                    Vec::new(),
                    Some(result.validation.error_code.to_owned()),
                ));
            }

            let weight = result.validation.calculated_weight;
            let weighted = session.prepared_weighted_vote_rlps[index]
                .clone()
                .expect("accepted preflight validation must prepare weighted vote bytes");
            session.total_weight = session.total_weight.saturating_add(weight);
            session.weighted_facts.push(PbftSyncCertVoteFact {
                vote_hash: result.validation.vote_hash,
                block_hash: result.validation.block_hash,
                period: result.validation.period,
                round: result.validation.round,
                step: result.validation.step,
                vote_type: result.validation.vote_type.into(),
                live_vote_valid: true,
                weight_present: true,
                weight,
            });
            session.weighted_vote_rlps.push(weighted);
            session.next_vote += 1;

            if let Some(effect) = result
                .slashing_transaction_effect
                .filter(|effect| effect.status.as_u8() == 0)
            {
                let effect_id = session.next_effect_id;
                session.next_effect_id = session.next_effect_id.wrapping_add(1).max(1);
                session.pending_slashing = Some((effect_id, effect.clone()));
                let step = PbftSyncCertBundleStep {
                    action: PbftSyncCertBundleAction::AwaitingSlashing,
                    session_id: session.session_id,
                    effect_id,
                    status: PbftSyncCertVoteBundleStatus::Accepted,
                    total_weight: session.total_weight,
                    two_t_plus_one: session.threshold.unwrap_or(0),
                    first_bad_vote_hash: H256::zero(),
                    error_code: String::new(),
                    weighted_vote_rlps: Vec::new(),
                    slashing_transaction_effect: Some(effect),
                };
                runtime.active = Some(session);
                return Ok(step);
            }
        }

        let cert_identity = session.weighted_facts.first().cloned();
        let validation = validate_pbft_sync_cert_vote_bundle(PbftSyncCertVoteBundleFact {
            block_period: session.block_period,
            block_hash: session.block_hash,
            votes: std::mem::take(&mut session.weighted_facts),
            check_weight_threshold: true,
            two_t_plus_one_found: session.threshold.is_some(),
            two_t_plus_one: session.threshold.unwrap_or(0),
        });
        if validation.valid {
            let first = cert_identity.context("PBFT_SYNC_CERT_MAPPING_VOTE_MISSING")?;
            self.verified_votes().ensure_sync_cert_mapping(
                first.period,
                first.round,
                first.step,
                first.block_hash,
            )?;
        }
        Ok(Self::sync_cert_terminal_step(
            session.session_id,
            validation,
            std::mem::take(&mut session.weighted_vote_rlps),
            None,
        ))
    }
}
