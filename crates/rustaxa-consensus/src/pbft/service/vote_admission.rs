//! Persists validated network and local votes and handles slashing.

use super::*;
use crate::network::service::measure_pbft_vote_stage;
use crate::pbft_vote_payload::{PbftVotePayloadRecord, build_pbft_vote_admission_payloads};
use rustaxa_pbft_voting::validation::InspectedPbftVoteInput;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// New local PBFT votes published since metrics collection started.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ValidatorVoteCounts {
    pub propose: u64,
    pub soft: u64,
    pub cert: u64,
    pub next: u64,
}

/// Latest local vote time and newly published local PBFT block count.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ValidatorParticipationStatus {
    pub last_vote_unix_seconds: Option<u64>,
    pub pbft_blocks_proposed: u64,
}

#[derive(Default)]
pub(super) struct LocalVoteCounters {
    propose: AtomicU64,
    soft: AtomicU64,
    cert: AtomicU64,
    next: AtomicU64,
    last_vote: AtomicU64,
    pbft_blocks_proposed: AtomicU64,
    pub(super) outcomes: diagnostics::VoteOutcomeCounters,
}

impl LocalVoteCounters {
    fn record(&self, vote_type: PbftVoteType) {
        let counter = match vote_type {
            PbftVoteType::Propose => &self.propose,
            PbftVoteType::Soft => &self.soft,
            PbftVoteType::Cert => &self.cert,
            PbftVoteType::Next => &self.next,
            PbftVoteType::Invalid => return,
        };
        counter.fetch_add(1, Ordering::Relaxed);
        if let Ok(elapsed) = SystemTime::now().duration_since(UNIX_EPOCH) {
            // Encode the epoch as one so zero means no observed vote.
            self.last_vote
                .store(elapsed.as_secs().saturating_add(1), Ordering::Relaxed);
        }
    }

    fn snapshot(&self) -> ValidatorVoteCounts {
        ValidatorVoteCounts {
            propose: self.propose.load(Ordering::Relaxed),
            soft: self.soft.load(Ordering::Relaxed),
            cert: self.cert.load(Ordering::Relaxed),
            next: self.next.load(Ordering::Relaxed),
        }
    }

    fn participation(&self) -> ValidatorParticipationStatus {
        ValidatorParticipationStatus {
            last_vote_unix_seconds: self.last_vote.load(Ordering::Relaxed).checked_sub(1),
            pbft_blocks_proposed: self.pbft_blocks_proposed.load(Ordering::Relaxed),
        }
    }
}

impl PbftService {
    pub(crate) fn enable_validator_vote_metrics(&self) {
        self.local_vote_counters
            .get_or_init(LocalVoteCounters::default);
    }

    pub(crate) fn validator_vote_counts(&self) -> ValidatorVoteCounts {
        self.local_vote_counters
            .get()
            .map_or_else(ValidatorVoteCounts::default, LocalVoteCounters::snapshot)
    }

    pub(crate) fn validator_participation(&self) -> ValidatorParticipationStatus {
        self.local_vote_counters.get().map_or_else(
            ValidatorParticipationStatus::default,
            LocalVoteCounters::participation,
        )
    }

    pub(super) fn record_local_pbft_block_proposal(&self) {
        if let Some(counters) = self.local_vote_counters.get() {
            counters
                .pbft_blocks_proposed
                .fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Validates and persists one canonical PBFT vote through Rust-owned FinalChain
    /// composition.
    ///
    /// Replay-cache marking is performed by the admission transaction so that
    /// validation failures and persistence rejections keep one deterministic
    /// replay mark per validation decision.
    ///
    /// The supplied canonical payload, validation policy, event flags, and
    /// progress context are consumed as one operation. The result pairs the
    /// terminal validation with the transactional admission report. Required
    /// writes commit before runtime publication; a rejected write restores the
    /// bounded runtime checkpoint and exposes no executor effects.
    pub fn admit_and_persist_verified_vote_with_final_chain(
        &self,
        final_chain: &FinalChain,
        canonical_vote_rlp: &[u8],
        request: PbftVoteAdmissionValidationRequest,
        flags: PbftVoteEventFactFlags,
        context: PbftVoteProgressContext,
        slashing_submitters: &[SlashingSubmitterIdentity],
    ) -> Result<PbftVoteAdmissionWithSlashingResult> {
        let validation = self.validate_vote_bytes(final_chain, canonical_vote_rlp, request)?;
        self.admit_validated_vote_with_slashing_resolver(
            canonical_vote_rlp,
            &validation,
            flags,
            context,
            None,
            || resolve_slashing_submitter_facts(final_chain, slashing_submitters),
        )
    }

    /// Validates and persists one vote using slashing account facts resolved at
    /// the retained external-EVM boundary.
    ///
    /// FinalChain remains authoritative for DPoS vote validation. The supplied
    /// facts carry only wallet order, nonce, and balance for slashing submission;
    /// malformed vote data, validation failures, and storage errors remain
    /// terminal without publishing a partial admission transition.
    pub fn admit_and_persist_verified_vote_with_external_slashing_facts(
        &self,
        final_chain: &FinalChain,
        canonical_vote_rlp: &[u8],
        request: PbftVoteAdmissionValidationRequest,
        flags: PbftVoteEventFactFlags,
        context: PbftVoteProgressContext,
        submitters: &[SlashingSubmitterIdentity],
    ) -> Result<PbftVoteAdmissionWithSlashingResult> {
        let validation = self.validate_vote_bytes(final_chain, canonical_vote_rlp, request)?;
        self.admit_validated_vote_with_slashing_resolver(
            canonical_vote_rlp,
            &validation,
            flags,
            context,
            None,
            || {
                Ok(submitters
                    .iter()
                    .map(|identity| SlashingSubmitterFact {
                        wallet_index: identity.wallet_index,
                        nonce: identity.nonce,
                        balance: identity.balance,
                    })
                    .collect())
            },
        )
    }

    /// Admits one locally generated vote and persists its own-vote row atomically.
    ///
    /// FinalChain-backed validation derives the authoritative weight. For a new
    /// accepted vote, the canonical weighted own-vote row and every progress
    /// write share one native batch while the verified-vote checkpoint remains
    /// reversible. Any append, lock, or commit failure rejects the publication
    /// and restores replay, admission, and retained weighted-payload state.
    /// Validation rejection and duplicate admission preserve their ordinary
    /// typed outcomes and do not write an own-vote row.
    pub fn admit_and_persist_local_generated_vote(
        &self,
        final_chain: &FinalChain,
        canonical_vote_rlp: &[u8],
        request: PbftVoteAdmissionValidationRequest,
        flags: PbftVoteEventFactFlags,
        context: PbftVoteProgressContext,
        submitters: &[SlashingSubmitterIdentity],
    ) -> Result<PbftVoteAdmissionWithSlashingResult> {
        self.admit_and_persist_local_generated_vote_with_slashing_resolver(
            final_chain,
            canonical_vote_rlp,
            request,
            flags,
            context,
            || Ok(submitters.to_vec()),
        )
    }

    pub(super) fn admit_and_persist_local_generated_vote_with_slashing_resolver(
        &self,
        final_chain: &FinalChain,
        canonical_vote_rlp: &[u8],
        request: PbftVoteAdmissionValidationRequest,
        flags: PbftVoteEventFactFlags,
        context: PbftVoteProgressContext,
        resolve_submitters: impl FnOnce() -> Result<Vec<SlashingSubmitterIdentity>>,
    ) -> Result<PbftVoteAdmissionWithSlashingResult> {
        let mut inspected = InspectedPbftVote::from_rlp(canonical_vote_rlp)?;
        if self.execution_guard.is_some() {
            let vote = inspected.inspection();
            self.require_unguarded_historical_vote(vote.period, vote.block_hash)?;
        }
        let validation = self.validate_inspected_vote(final_chain, &mut inspected, request)?;
        let own_vote = if validation.accepted && validation.weight_calculated {
            let payload =
                build_weighted_pbft_vote_payload(canonical_vote_rlp, validation.calculated_weight)?;
            Some(PbftVoteStorageRecord {
                hash: payload.hash,
                vote_rlp: payload.vote_rlp,
            })
        } else {
            None
        };
        let result = self.admit_validated_vote_with_slashing_resolver(
            canonical_vote_rlp,
            &validation,
            flags,
            context,
            own_vote,
            || {
                Ok(resolve_submitters()?
                    .iter()
                    .map(|identity| SlashingSubmitterFact {
                        wallet_index: identity.wallet_index,
                        nonce: identity.nonce,
                        balance: identity.balance,
                    })
                    .collect())
            },
        )?;
        if let Some(counters) = self.local_vote_counters.get()
            && result.validation.accepted
            && result.validation.weight_calculated
            && result.transaction.transition_published
            && result
                .transaction
                .outcome
                .add_outcome
                .as_ref()
                .is_some_and(|add| add.inserted)
        {
            counters.record(result.validation.vote_type);
        }
        Ok(result)
    }

    /// Publishes one validated vote transition and resolves slashing accounts
    /// only when that transition proves a double-vote conflict.
    ///
    /// Ordinary and duplicate-hash admissions never sample account state, so
    /// transient FinalChain account-snapshot lag cannot reject a valid packet.
    /// Conflict publication precedes resolution; an unavailable account view
    /// therefore returns an infrastructure error without fabricating a proof
    /// transaction or rolling back the deterministic conflict observation.
    pub(super) fn admit_validated_vote_with_slashing_resolver(
        &self,
        canonical_vote_rlp: &[u8],
        validation: &PbftCanonicalVoteValidation,
        flags: PbftVoteEventFactFlags,
        context: PbftVoteProgressContext,
        own_vote: Option<PbftVoteStorageRecord>,
        resolve_submitters: impl FnOnce() -> Result<Vec<SlashingSubmitterFact>>,
    ) -> Result<PbftVoteAdmissionWithSlashingResult> {
        self.admit_vote_with_slashing_resolver(
            validation,
            flags,
            context,
            own_vote.map(|vote| (canonical_vote_rlp, vote)),
            |weight| build_pbft_vote_admission_payloads(canonical_vote_rlp, weight),
            resolve_submitters,
        )
    }

    fn admit_vote_with_slashing_resolver(
        &self,
        validation: &PbftCanonicalVoteValidation,
        flags: PbftVoteEventFactFlags,
        context: PbftVoteProgressContext,
        local_vote: Option<(&[u8], PbftVoteStorageRecord)>,
        build_payloads: impl FnOnce(u64) -> Result<(PbftVotePayloadRecord, PbftVotePayloadRecord)>,
        resolve_submitters: impl FnOnce() -> Result<Vec<SlashingSubmitterFact>>,
    ) -> Result<PbftVoteAdmissionWithSlashingResult> {
        let transaction = if let Some((canonical_vote_rlp, own_vote)) = local_vote {
            self.verified_votes()
                .lock()?
                .admit_validated_local_vote_transactional(
                    canonical_vote_rlp,
                    validation,
                    flags,
                    context,
                    own_vote,
                    |write| persist_local_vote_admission(self.verified_votes().storage(), write),
                )?
        } else {
            measure_pbft_vote_stage!(PublishAdmission, {
                self.verified_votes().lock().and_then(|mut votes| {
                    votes.admit_validated_vote_transactional_with_payload(
                        validation,
                        flags,
                        context,
                        build_payloads,
                        |write| persist_pbft_vote_progress(self.verified_votes().storage(), write),
                    )
                })
            })?
        };

        if transaction.transition_published
            && let Some(bundle) = &transaction.outcome.two_t_plus_one_bundle
        {
            let stage = match bundle.kind {
                crate::verified_votes::TwoTPlusOneVotedBlockType::SoftVotedBlock => {
                    Some((0, "soft_quorum"))
                }
                crate::verified_votes::TwoTPlusOneVotedBlockType::CertVotedBlock => {
                    Some((6, "cert_quorum"))
                }
                _ => None,
            };
            if let Some((index, name)) = stage {
                crate::consensus_state_actions::observe_cert_stage(
                    index,
                    name,
                    bundle.period,
                    bundle.round,
                    bundle.step,
                    bundle.block_hash,
                );
            }
        }

        let slashing_transaction_effect = if transaction.transition_published {
            transaction
                .outcome
                .slashing_payloads
                .as_ref()
                .map(|payloads| {
                    measure_pbft_vote_stage!(PlanSlashing, {
                        let submitters = resolve_submitters()?;
                        let progress_fact = transaction
                            .outcome
                            .precheck
                            .progress_fact
                            .as_ref()
                            .ok_or_else(|| {
                                anyhow::anyhow!(
                                    "PBFT_SERVICE_SLASHING_CONFLICT_MISSING_PROGRESS_FACT"
                                )
                            })?;
                        self.slashing
                            .plan_double_voting_proof(DoubleVotingProofInput {
                                vote_a_hash: payloads.incoming.hash,
                                vote_b_hash: payloads.conflicting.hash,
                                vote_a_period: progress_fact.identity.period,
                                vote_b_period: progress_fact.identity.period,
                                vote_a_round: progress_fact.identity.round,
                                vote_b_round: progress_fact.identity.round,
                                vote_a_step: progress_fact.identity.step,
                                vote_b_step: progress_fact.identity.step,
                                vote_a_rlp: payloads.incoming.vote_rlp.clone(),
                                vote_b_rlp: payloads.conflicting.vote_rlp.clone(),
                                submitters,
                            })
                            .map(Into::into)
                    })
                })
                .transpose()?
        } else {
            None
        };

        Ok(PbftVoteAdmissionWithSlashingResult {
            validation: validation.clone(),
            transaction,
            slashing_transaction_effect,
        })
    }

    /// Validates, persists, and publishes one network-ingress PBFT vote.
    ///
    /// Packet routing supplies only canonical vote bytes and ordered signing
    /// identities. This root task derives the live manager cursor, committee
    /// policy, quorum threshold, and slashing policy from the restored PBFT
    /// service. FinalChain remains the authoritative DPoS/account boundary.
    /// A published double-vote returns a typed transaction effect; signing and
    /// transaction insertion remain external and must be reported separately.
    pub fn admit_network_verified_vote(
        &self,
        final_chain: &FinalChain,
        canonical_vote_rlp: &[u8],
        slashing_submitters: &[SlashingSubmitterIdentity],
    ) -> Result<PbftVoteAdmissionWithSlashingResult> {
        let vote = measure_pbft_vote_stage!(
            InspectAdmission,
            InspectedPbftVote::from_rlp(canonical_vote_rlp)
        )?;
        self.admit_network_vote(final_chain, vote, slashing_submitters, |weight| {
            build_pbft_vote_admission_payloads(canonical_vote_rlp, weight)
        })
    }

    pub(crate) fn admit_network_inspected_vote(
        &self,
        final_chain: &FinalChain,
        input: &InspectedPbftVoteInput<'_>,
        slashing_submitters: &[SlashingSubmitterIdentity],
    ) -> Result<PbftVoteAdmissionWithSlashingResult> {
        self.admit_network_vote(
            final_chain,
            input.start_validation(),
            slashing_submitters,
            |weight| input.build_admission_payloads(weight),
        )
    }

    fn admit_network_vote(
        &self,
        final_chain: &FinalChain,
        mut vote: InspectedPbftVote,
        slashing_submitters: &[SlashingSubmitterIdentity],
        build_payloads: impl FnOnce(u64) -> Result<(PbftVotePayloadRecord, PbftVotePayloadRecord)>,
    ) -> Result<PbftVoteAdmissionWithSlashingResult> {
        let inspection = vote.inspection();
        let manager = measure_pbft_vote_stage!(SnapshotManager, self.manager_snapshot());
        let threshold = inspection.period.checked_sub(1).and_then(|period| {
            measure_pbft_vote_stage!(
                ResolveThreshold,
                self.public_vote_threshold(final_chain, period, inspection.vote_type)
            )
            .ok()
            .filter(|plan| {
                plan.status == PbftTwoTPlusOneThresholdStatus::Available && plan.has_threshold
            })
            .map(|plan| plan.threshold)
        });
        let request = PbftVoteAdmissionValidationRequest {
            strict_vrf: true,
            committee_size: self.committee_size,
            number_of_proposers: self.number_of_proposers,
            has_preverified_weight: !self.strict_ingress && inspection.has_embedded_weight,
            preverified_weight: if self.strict_ingress {
                0
            } else {
                inspection.embedded_weight
            },
        };
        let validation = measure_pbft_vote_stage!(
            ValidateAdmission,
            self.validate_inspected_vote_with_cache(
                final_chain,
                &mut vote,
                request,
                self.strict_network_vrf_cache.as_ref(),
            )
        )?;
        self.admit_vote_with_slashing_resolver(
            &validation,
            PbftVoteEventFactFlags {
                vote_already_known: false,
                carries_proposed_block: true,
                valid_stale_reward_vote: false,
            },
            PbftVoteProgressContext {
                current_period: manager.period,
                current_round: manager.round,
                max_future_period_delta: u64::MAX,
                two_t_plus_one_threshold: threshold,
                require_proposed_block_sidecar: false,
                slashing_enabled: self.slashing_enabled,
            },
            None,
            build_payloads,
            || resolve_slashing_submitter_facts(final_chain, slashing_submitters),
        )
    }
}
