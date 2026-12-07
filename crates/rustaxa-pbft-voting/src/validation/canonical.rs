//! Validates a decoded vote with external DPoS and VRF facts.

use super::*;

mod verification_cache;

pub use verification_cache::StrictVrfVerificationCache;
use verification_cache::StrictVrfVerificationInput;

/// Work performed at the strict VRF verification checkpoint.
#[derive(Debug, Eq, PartialEq)]
pub enum StrictVrfVerification {
    Invoked,
    CacheHit,
}

/// Validates canonical legacy PBFT vote bytes from external state facts.
///
/// This function composes byte inspection, VRF proof verification, threshold
/// selection, weight calculation, and the existing PBFT vote validation planner.
/// It does not read node state or mutate live vote objects.
pub fn validate_canonical_pbft_vote(
    vote_rlp: &[u8],
    facts: PbftVoteValidationExternalFacts,
) -> Result<PbftCanonicalVoteValidation> {
    InspectedPbftVote::from_rlp(vote_rlp)?.validate(facts)
}

/// Holds the signer and proof for one decoded vote across validation checkpoints.
/// Only byte inspection can construct this type. Each call evaluates the supplied
/// stake facts and returns its own decision and replay instruction.
pub struct InspectedPbftVote {
    inspection: PbftCanonicalVoteInspection,
    last_proof: Option<CheckedProof>,
}

/// Binds signature inspection and decoded signed fields to the original vote bytes.
pub struct InspectedPbftVoteInput<'a> {
    vote_rlp: &'a [u8],
    fields: Option<InspectedSignedVoteFields<'a>>,
}

impl<'a> InspectedPbftVoteInput<'a> {
    /// Inspects the exact supplied bytes and retains their signed fields.
    pub fn from_rlp(vote_rlp: &'a [u8]) -> Self {
        Self {
            vote_rlp,
            fields: inspect_signed_vote_fields(vote_rlp).ok(),
        }
    }

    /// Returns the complete input, including any embedded weight.
    pub fn vote_rlp(&self) -> &'a [u8] {
        self.vote_rlp
    }

    /// Returns inspection facts for a decoded vote.
    pub fn inspection(&self) -> Option<&PbftCanonicalVoteInspection> {
        self.fields.as_ref().map(|fields| &fields.inspection)
    }

    /// Starts validation for this input without recovering the signer again.
    pub fn start_validation(&self) -> InspectedPbftVote {
        InspectedPbftVote {
            inspection: self
                .inspection()
                .cloned()
                .unwrap_or_else(wire::malformed_inspection),
            last_proof: None,
        }
    }

    pub(crate) fn signed_fields(&self) -> Option<&InspectedSignedVoteFields<'a>> {
        self.fields.as_ref()
    }
}

struct CheckedProof {
    public_key: [u8; VRF_PUBLIC_KEY_BYTES],
    strict: bool,
    output: Option<[u8; VRF_OUTPUT_BYTES]>,
    cache_on_accept: bool,
}

impl InspectedPbftVote {
    /// Decodes one vote and records any peer-data failure as an inspection status.
    pub fn from_rlp(vote_rlp: &[u8]) -> Result<Self> {
        Ok(Self {
            inspection: inspect_canonical_pbft_vote(vote_rlp)?,
            last_proof: None,
        })
    }

    /// Returns the immutable identity used for stake and VRF key lookups.
    pub fn inspection(&self) -> &PbftCanonicalVoteInspection {
        &self.inspection
    }

    /// Validates this vote with the supplied facts. Proof results can be reused
    /// only for this vote, key and strictness. Library errors allow a later retry.
    pub fn validate(
        &mut self,
        facts: PbftVoteValidationExternalFacts,
    ) -> Result<PbftCanonicalVoteValidation> {
        self.validate_with_strict_vrf_cache(facts, None, |_| {})
    }

    /// Calls the observer on each actual strict VRF verification.
    pub fn validate_observing_strict_vrf(
        &mut self,
        facts: PbftVoteValidationExternalFacts,
        on_verify: impl FnOnce(),
    ) -> Result<PbftCanonicalVoteValidation> {
        self.validate_with_strict_vrf_cache(facts, None, |work| {
            if matches!(work, StrictVrfVerification::Invoked) {
                on_verify();
            }
        })
    }

    /// Reuses strict VRF output across votes. Each call evaluates the supplied
    /// stake facts. The observer records a shared cache hit or a verifier call.
    pub fn validate_with_strict_vrf_cache(
        &mut self,
        facts: PbftVoteValidationExternalFacts,
        cache: Option<&StrictVrfVerificationCache>,
        observe: impl FnOnce(StrictVrfVerification),
    ) -> Result<PbftCanonicalVoteValidation> {
        let inspection = &self.inspection;
        let no_evidence = VoteValidationEvidence::default();
        match inspection.status {
            PbftCanonicalVoteInspectionStatus::MalformedRlp => {
                return Ok(validation_result(
                    inspection,
                    PbftVoteValidationPlan::rejected(
                        PbftVoteValidationStatus::InvalidVoteType,
                        false,
                    ),
                    "PBFT_CANONICAL_VOTE_MALFORMED_RLP",
                    no_evidence,
                ));
            }
            PbftCanonicalVoteInspectionStatus::InvalidSignature => {
                return Ok(validation_from_plan(
                    inspection,
                    PbftVoteValidationPlan::rejected(
                        PbftVoteValidationStatus::InvalidSignature,
                        true,
                    ),
                    no_evidence,
                ));
            }
            PbftCanonicalVoteInspectionStatus::Valid => {}
        }

        if facts.has_preverified_weight {
            let fact = PbftVoteValidationFact {
                vote_type: inspection.vote_type,
                dpos_vote_count_ready: facts.preverified_weight > 0,
                dpos_vote_count: facts.preverified_weight,
                vrf_key_ready: true,
                has_vrf_key: true,
                signature_ready: true,
                signature_valid: inspection.signature_valid,
                vrf_sortition_ready: true,
                vrf_sortition_valid: true,
                total_dpos_vote_count_ready: facts.preverified_weight > 0,
                total_dpos_vote_count: facts.preverified_weight,
                weight_ready: facts.preverified_weight > 0,
                weight: facts.preverified_weight,
                future_dpos_state: false,
                unknown_error: false,
                committee_size: facts.committee_size,
                number_of_proposers: facts.number_of_proposers,
            };
            let plan = plan_pbft_vote_validation(fact);
            return Ok(validation_from_plan(
                inspection,
                plan,
                VoteValidationEvidence {
                    vrf_output: Some([0; VRF_OUTPUT_BYTES]),
                    weight: Some(facts.preverified_weight),
                },
            ));
        }

        let mut fact = PbftVoteValidationFact {
            vote_type: inspection.vote_type,
            dpos_vote_count_ready: facts.voter_dpos_ready,
            dpos_vote_count: facts.voter_dpos_vote_count,
            vrf_key_ready: facts.vrf_key_ready,
            has_vrf_key: facts.has_vrf_key,
            signature_ready: true,
            signature_valid: inspection.signature_valid,
            vrf_sortition_ready: false,
            vrf_sortition_valid: false,
            total_dpos_vote_count_ready: facts.total_dpos_ready,
            total_dpos_vote_count: facts.total_dpos_vote_count,
            weight_ready: false,
            weight: 0,
            future_dpos_state: facts.future_dpos_state,
            unknown_error: facts.unknown_error,
            committee_size: facts.committee_size,
            number_of_proposers: facts.number_of_proposers,
        };

        let mut plan = plan_pbft_vote_validation(fact);
        if plan.rejected || !facts.vrf_key_ready || !facts.has_vrf_key {
            return Ok(validation_from_plan(inspection, plan, no_evidence));
        }

        let vrf_output = match &self.last_proof {
            Some(proof)
                if proof.public_key == facts.vrf_public_key && proof.strict == facts.strict_vrf =>
            {
                proof.output
            }
            _ => {
                let (output, cache_on_accept) = if facts.strict_vrf {
                    let input = StrictVrfVerificationInput::new(inspection, facts.vrf_public_key);
                    if let Some(output) = cache.and_then(|cache| cache.get(&input)) {
                        observe(StrictVrfVerification::CacheHit);
                        (Some(output), false)
                    } else {
                        let message = legacy_vrf_message_rlp(
                            inspection.period,
                            inspection.round,
                            inspection.step,
                        );
                        observe(StrictVrfVerification::Invoked);
                        let output = vrf::verify_output(
                            &facts.vrf_public_key,
                            &inspection.vrf_proof,
                            &message,
                        )?;
                        (output, cache.is_some() && output.is_some())
                    }
                } else {
                    (Some(vrf::proof_to_hash(&inspection.vrf_proof)?), false)
                };
                self.last_proof = Some(CheckedProof {
                    public_key: facts.vrf_public_key,
                    strict: facts.strict_vrf,
                    output,
                    cache_on_accept,
                });
                output
            }
        };
        fact.vrf_sortition_ready = true;
        fact.vrf_sortition_valid = vrf_output.is_some();
        plan = plan_pbft_vote_validation(fact);
        let mut evidence = VoteValidationEvidence {
            vrf_output,
            ..no_evidence
        };
        let Some(vrf_output) = vrf_output else {
            return Ok(validation_from_plan(inspection, plan, evidence));
        };
        if plan.rejected || !facts.total_dpos_ready {
            return Ok(validation_from_plan(inspection, plan, evidence));
        }
        if !plan.has_sortition_threshold {
            return Ok(validation_result(
                inspection,
                plan,
                "PBFT_VOTE_VALIDATION_MISSING_SORTITION_THRESHOLD",
                evidence,
            ));
        }

        let weight = calculate_pbft_vote_weight(
            facts.voter_dpos_vote_count,
            facts.total_dpos_vote_count,
            plan.sortition_threshold,
            &vrf_output,
            &inspection.recovered_public_key,
        )?;
        evidence.weight = Some(weight);
        fact.weight_ready = true;
        fact.weight = weight;
        plan = plan_pbft_vote_validation(fact);
        if plan.accepted
            && let Some(cache) = cache
            && let Some(proof) = &mut self.last_proof
            && proof.cache_on_accept
        {
            let input = StrictVrfVerificationInput::new(inspection, facts.vrf_public_key);
            cache.insert(input, vrf_output);
            proof.cache_on_accept = false;
        }
        Ok(validation_from_plan(inspection, plan, evidence))
    }
}

#[derive(Default)]
struct VoteValidationEvidence {
    vrf_output: Option<[u8; VRF_OUTPUT_BYTES]>,
    weight: Option<u64>,
}

fn validation_from_plan(
    inspection: &PbftCanonicalVoteInspection,
    plan: PbftVoteValidationPlan,
    evidence: VoteValidationEvidence,
) -> PbftCanonicalVoteValidation {
    validation_result(
        inspection,
        plan,
        vote_validation_error_code(plan.status),
        evidence,
    )
}

fn validation_result(
    inspection: &PbftCanonicalVoteInspection,
    plan: PbftVoteValidationPlan,
    error_code: &'static str,
    evidence: VoteValidationEvidence,
) -> PbftCanonicalVoteValidation {
    PbftCanonicalVoteValidation {
        status: plan.status,
        error_code,
        accepted: plan.accepted,
        rejected: plan.rejected,
        mark_validated_replay: plan.mark_validated_replay,
        vote_hash: inspection.vote_hash,
        signing_hash: inspection.signing_hash,
        block_hash: inspection.block_hash,
        period: inspection.period,
        round: inspection.round,
        step: inspection.step,
        vote_type: inspection.vote_type,
        recovered_voter: inspection.recovered_voter,
        recovered_public_key: inspection.recovered_public_key,
        signature_valid: inspection.signature_valid,
        vrf_valid: evidence.vrf_output.is_some(),
        has_sortition_threshold: evidence.weight.is_some() || plan.has_sortition_threshold,
        sortition_threshold: plan.sortition_threshold,
        weight_calculated: evidence.weight.is_some(),
        calculated_weight: evidence.weight.unwrap_or_default(),
        vrf_output: evidence.vrf_output.unwrap_or([0; VRF_OUTPUT_BYTES]),
    }
}

const fn vote_validation_error_code(status: PbftVoteValidationStatus) -> &'static str {
    match status {
        PbftVoteValidationStatus::Pending | PbftVoteValidationStatus::Valid => "",
        PbftVoteValidationStatus::ZeroStake => "PBFT_VOTE_VALIDATION_ZERO_STAKE",
        PbftVoteValidationStatus::MissingVrfKey => "PBFT_VOTE_VALIDATION_MISSING_VRF_KEY",
        PbftVoteValidationStatus::InvalidSignature => "PBFT_VOTE_VALIDATION_INVALID_SIGNATURE",
        PbftVoteValidationStatus::InvalidVrfProof => "PBFT_VOTE_VALIDATION_INVALID_VRF_PROOF",
        PbftVoteValidationStatus::ZeroWeight => "PBFT_VOTE_VALIDATION_ZERO_WEIGHT",
        PbftVoteValidationStatus::FutureDposState => "PBFT_VOTE_VALIDATION_FUTURE_DPOS_STATE",
        PbftVoteValidationStatus::UnknownError => "PBFT_VOTE_VALIDATION_UNKNOWN_ERROR",
        PbftVoteValidationStatus::InvalidVoteType => "PBFT_VOTE_VALIDATION_INVALID_VOTE_TYPE",
    }
}
