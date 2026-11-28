//! Begins weighted sync certificate admission after checking bundle shape.

use super::*;

/// Native current-certificate admission session action.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum PbftSyncCertBundleAction {
    /// One external signing and transaction-insertion effect must be reported.
    AwaitingSlashing = 0,
    /// All votes were admitted and the native weight threshold was satisfied.
    Accepted = 1,
    /// Shape, vote, persistence, or threshold validation rejected the bundle.
    Rejected = 2,
}

impl PbftSyncCertBundleAction {
    /// Returns the stable CXX action code.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// One resumable step of native current-certificate admission.
///
/// `AwaitingSlashing` carries exactly one effect and no authoritative weighted
/// bundle. `Accepted` is the only action that carries weighted vote payloads.
/// `session_id` and `effect_id` make external reports retry- and mismatch-safe.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PbftSyncCertBundleStep {
    pub action: PbftSyncCertBundleAction,
    pub session_id: u64,
    pub effect_id: u64,
    pub status: PbftSyncCertVoteBundleStatus,
    pub total_weight: u64,
    pub two_t_plus_one: u64,
    pub first_bad_vote_hash: H256,
    pub error_code: String,
    pub weighted_vote_rlps: Vec<Vec<u8>>,
    pub slashing_transaction_effect: Option<SlashingTransactionEffect>,
}

pub(super) fn sync_cert_bundle_error_code(status: PbftSyncCertVoteBundleStatus) -> &'static str {
    match status {
        PbftSyncCertVoteBundleStatus::Accepted => "",
        PbftSyncCertVoteBundleStatus::Empty => "PBFT_SYNC_CERT_BUNDLE_EMPTY",
        PbftSyncCertVoteBundleStatus::PeriodMismatch => "PBFT_SYNC_CERT_BUNDLE_PERIOD_MISMATCH",
        PbftSyncCertVoteBundleStatus::RoundMismatch => "PBFT_SYNC_CERT_BUNDLE_ROUND_MISMATCH",
        PbftSyncCertVoteBundleStatus::VoteTypeMismatch => {
            "PBFT_SYNC_CERT_BUNDLE_VOTE_TYPE_MISMATCH"
        }
        PbftSyncCertVoteBundleStatus::StepMismatch => "PBFT_SYNC_CERT_BUNDLE_STEP_MISMATCH",
        PbftSyncCertVoteBundleStatus::BlockHashMismatch => {
            "PBFT_SYNC_CERT_BUNDLE_BLOCK_HASH_MISMATCH"
        }
        PbftSyncCertVoteBundleStatus::LiveVoteInvalid => "PBFT_SYNC_CERT_BUNDLE_LIVE_VOTE_INVALID",
        PbftSyncCertVoteBundleStatus::MissingWeight => "PBFT_SYNC_CERT_BUNDLE_MISSING_WEIGHT",
        PbftSyncCertVoteBundleStatus::ThresholdMissing => "PBFT_SYNC_CERT_BUNDLE_THRESHOLD_MISSING",
        PbftSyncCertVoteBundleStatus::InsufficientWeight => {
            "PBFT_SYNC_CERT_BUNDLE_INSUFFICIENT_WEIGHT"
        }
    }
}

impl PbftService {
    /// Begins native current-certificate admission and advances until either an
    /// external slashing effect or a terminal validation result is reached.
    ///
    /// The complete bundle and threshold lookup are resolved before any vote
    /// state is mutated. Ordered slashing submitter account facts are requested
    /// lazily only after admission identifies a double-vote conflict. Only one
    /// session may be active; callers must report every `AwaitingSlashing` step
    /// before Rust admits the next vote.
    pub fn begin_pbft_sync_cert_bundle<S>(
        &self,
        final_chain: &FinalChain,
        block_period: u64,
        block_hash: H256,
        canonical_vote_rlps: Vec<Vec<u8>>,
        mut resolve_slashing_submitters: S,
    ) -> Result<PbftSyncCertBundleStep>
    where
        S: FnMut() -> Result<Vec<SlashingSubmitterIdentity>>,
    {
        let mut inspections = Vec::with_capacity(canonical_vote_rlps.len());
        let mut shape_votes = Vec::with_capacity(canonical_vote_rlps.len());
        for vote_rlp in &canonical_vote_rlps {
            let inspection = inspect_canonical_pbft_vote(vote_rlp)?;
            if inspection.status == PbftCanonicalVoteInspectionStatus::MalformedRlp {
                return Ok(Self::sync_cert_terminal_step(
                    0,
                    PbftSyncCertVoteBundleValidation {
                        valid: false,
                        status: PbftSyncCertVoteBundleStatus::LiveVoteInvalid,
                        total_weight: 0,
                        two_t_plus_one: 0,
                        first_bad_vote_hash: inspection.vote_hash,
                    },
                    Vec::new(),
                    Some(inspection.error_code.to_owned()),
                ));
            }
            shape_votes.push(PbftSyncCertVoteFact {
                vote_hash: inspection.vote_hash,
                block_hash: inspection.block_hash,
                period: inspection.period,
                round: inspection.round,
                step: inspection.step,
                vote_type: inspection.vote_type.into(),
                live_vote_valid: true,
                weight_present: inspection.has_embedded_weight,
                weight: inspection.embedded_weight,
            });
            inspections.push(inspection);
        }

        let shape = validate_pbft_sync_cert_vote_bundle(PbftSyncCertVoteBundleFact {
            block_period,
            block_hash,
            votes: shape_votes,
            check_weight_threshold: false,
            two_t_plus_one_found: false,
            two_t_plus_one: 0,
        });
        if !shape.valid {
            return Ok(Self::sync_cert_terminal_step(0, shape, Vec::new(), None));
        }

        let strict_all = self.strict_ingress || block_period.is_multiple_of(100);
        let strict_index = if strict_all {
            None
        } else {
            Some(rand::rng().random_range(0..canonical_vote_rlps.len()))
        };
        let threshold_plan = self
            .verified_votes_two_t_plus_one_threshold_with_final_chain(
                final_chain,
                PbftTwoTPlusOneThresholdFact {
                    pbft_period: block_period.saturating_sub(1),
                    vote_type: PbftVoteType::Cert,
                    current_pbft_chain_size: 0,
                    committee_size: self.committee_size,
                    number_of_proposers: self.number_of_proposers,
                    has_total_dpos_votes_count: false,
                    total_dpos_votes_count: 0,
                    future_dpos_state: false,
                    unknown_error: false,
                },
            )
            .ok();
        let threshold = threshold_plan.as_ref().and_then(|plan| {
            (plan.status == PbftTwoTPlusOneThresholdStatus::Available && plan.has_threshold)
                .then_some(plan.threshold)
        });
        let mut canonical_votes = Vec::with_capacity(canonical_vote_rlps.len());
        let mut validations = Vec::with_capacity(canonical_vote_rlps.len());
        let mut prepared_weighted_vote_rlps = Vec::with_capacity(canonical_vote_rlps.len());
        for (index, (vote_rlp, inspection)) in
            canonical_vote_rlps.into_iter().zip(inspections).enumerate()
        {
            let canonical = if inspection.signature_valid {
                build_slashing_pbft_vote_payload(&vote_rlp)?.vote_rlp
            } else {
                vote_rlp
            };
            let strict_vrf = strict_all || strict_index == Some(index);
            let (validation, _) = self
                .validate_verified_vote_with_final_chain_internal(
                    final_chain,
                    &canonical,
                    PbftVoteAdmissionValidationRequest {
                        strict_vrf,
                        committee_size: self.committee_size,
                        number_of_proposers: self.number_of_proposers,
                        has_preverified_weight: false,
                        preverified_weight: 0,
                    },
                    false,
                )
                .context("PBFT_SYNC_CERT_VOTE_VALIDATION")?;
            let prepared_weighted = (validation.accepted && validation.weight_calculated)
                .then(|| {
                    build_weighted_pbft_vote_payload(&canonical, validation.calculated_weight)
                        .map(|payload| payload.vote_rlp)
                })
                .transpose()?;
            canonical_votes.push(canonical);
            validations.push(validation);
            prepared_weighted_vote_rlps.push(prepared_weighted);
        }
        let manager = self.manager_snapshot();

        let session_id = {
            let mut runtime = self
                .sync_cert_bundle
                .lock()
                .map_err(|_| anyhow::anyhow!("PBFT_SYNC_CERT_BUNDLE_LOCK_POISONED"))?;
            anyhow::ensure!(
                runtime.active.is_none(),
                "PBFT_SYNC_CERT_BUNDLE_ALREADY_ACTIVE"
            );
            let session_id = runtime.next_session_id;
            runtime.next_session_id = runtime.next_session_id.wrapping_add(1).max(1);
            runtime.last_report = None;
            runtime.active = Some(PbftSyncCertBundleSession {
                session_id,
                block_period,
                block_hash,
                canonical_vote_rlps: canonical_votes,
                validations,
                prepared_weighted_vote_rlps,
                threshold,
                manager_period: manager.period,
                manager_round: manager.round,
                next_vote: 0,
                next_effect_id: 1,
                pending_slashing: None,
                weighted_vote_rlps: Vec::new(),
                weighted_facts: Vec::new(),
                total_weight: 0,
            });
            session_id
        };
        let step = match self.advance_pbft_sync_cert_bundle(&mut resolve_slashing_submitters) {
            Ok(step) => step,
            Err(error) => {
                self.abort_pbft_sync_cert_bundle(session_id)?;
                return Err(error);
            }
        };
        debug_assert_eq!(step.session_id, session_id);
        Ok(step)
    }
}
