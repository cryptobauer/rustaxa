//! Validates a decoded vote with external DPoS and VRF facts.

use super::*;

/// Validates canonical legacy PBFT vote bytes from external state facts.
///
/// This function composes byte inspection, VRF proof verification, threshold
/// selection, weight calculation, and the existing PBFT vote validation planner.
/// It does not read node state or mutate live vote objects.
pub fn validate_canonical_pbft_vote(
    vote_rlp: &[u8],
    facts: PbftVoteValidationExternalFacts,
) -> Result<PbftCanonicalVoteValidation> {
    let inspection = inspect_canonical_pbft_vote(vote_rlp)?;
    if inspection.status == PbftCanonicalVoteInspectionStatus::MalformedRlp {
        return Ok(validation_from_inspection(
            inspection,
            PbftVoteValidationStatus::InvalidVoteType,
            "PBFT_CANONICAL_VOTE_MALFORMED_RLP",
            VoteValidationEvidence {
                vrf_valid: false,
                has_sortition_threshold: false,
                sortition_threshold: 0,
                weight_calculated: false,
                calculated_weight: 0,
                vrf_output: [0; VRF_OUTPUT_BYTES],
            },
        ));
    }
    if inspection.status == PbftCanonicalVoteInspectionStatus::InvalidSignature {
        return Ok(validation_from_inspection(
            inspection,
            PbftVoteValidationStatus::InvalidSignature,
            "PBFT_VOTE_VALIDATION_INVALID_SIGNATURE",
            VoteValidationEvidence {
                vrf_valid: false,
                has_sortition_threshold: false,
                sortition_threshold: 0,
                weight_calculated: false,
                calculated_weight: 0,
                vrf_output: [0; VRF_OUTPUT_BYTES],
            },
        ));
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
            vote_validation_error_code(plan.status),
            VoteValidationEvidence {
                vrf_valid: true,
                has_sortition_threshold: true,
                sortition_threshold: plan.sortition_threshold,
                weight_calculated: true,
                calculated_weight: facts.preverified_weight,
                vrf_output: [0; VRF_OUTPUT_BYTES],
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
        return Ok(validation_from_plan(
            inspection,
            plan,
            vote_validation_error_code(plan.status),
            VoteValidationEvidence {
                vrf_valid: false,
                has_sortition_threshold: false,
                sortition_threshold: 0,
                weight_calculated: false,
                calculated_weight: 0,
                vrf_output: [0; VRF_OUTPUT_BYTES],
            },
        ));
    }

    let vrf_message = legacy_vrf_message_rlp(inspection.period, inspection.round, inspection.step);
    let vrf_output = verify_pbft_vrf_output(
        &facts.vrf_public_key,
        &inspection.vrf_proof,
        &vrf_message,
        facts.strict_vrf,
    )?;
    fact.vrf_sortition_ready = true;
    fact.vrf_sortition_valid = vrf_output.is_some();
    plan = plan_pbft_vote_validation(fact);
    let Some(vrf_output) = vrf_output else {
        return Ok(validation_from_plan(
            inspection,
            plan,
            vote_validation_error_code(plan.status),
            VoteValidationEvidence {
                vrf_valid: true,
                has_sortition_threshold: false,
                sortition_threshold: 0,
                weight_calculated: false,
                calculated_weight: 0,
                vrf_output: [0; VRF_OUTPUT_BYTES],
            },
        ));
    };

    if plan.rejected || !facts.total_dpos_ready {
        return Ok(validation_from_plan(
            inspection,
            plan,
            vote_validation_error_code(plan.status),
            VoteValidationEvidence {
                vrf_valid: true,
                has_sortition_threshold: false,
                sortition_threshold: 0,
                weight_calculated: false,
                calculated_weight: 0,
                vrf_output,
            },
        ));
    }
    if !plan.has_sortition_threshold {
        return Ok(validation_from_plan(
            inspection,
            plan,
            "PBFT_VOTE_VALIDATION_MISSING_SORTITION_THRESHOLD",
            VoteValidationEvidence {
                vrf_valid: true,
                has_sortition_threshold: false,
                sortition_threshold: 0,
                weight_calculated: false,
                calculated_weight: 0,
                vrf_output,
            },
        ));
    }

    let weight = calculate_pbft_vote_weight(
        facts.voter_dpos_vote_count,
        facts.total_dpos_vote_count,
        plan.sortition_threshold,
        &vrf_output,
        &inspection.recovered_public_key,
    )?;
    fact.weight_ready = true;
    fact.weight = weight;
    plan = plan_pbft_vote_validation(fact);

    Ok(validation_from_plan(
        inspection,
        plan,
        vote_validation_error_code(plan.status),
        VoteValidationEvidence {
            vrf_valid: true,
            has_sortition_threshold: true,
            sortition_threshold: plan.sortition_threshold,
            weight_calculated: true,
            calculated_weight: weight,
            vrf_output,
        },
    ))
}

fn verify_pbft_vrf_output(
    public_key: &[u8; VRF_PUBLIC_KEY_BYTES],
    proof: &[u8; VRF_PROOF_BYTES],
    message: &[u8],
    strict: bool,
) -> Result<Option<[u8; VRF_OUTPUT_BYTES]>> {
    if strict {
        vrf::verify_output(public_key, proof, message)
    } else {
        Ok(Some(vrf::proof_to_hash(proof)?))
    }
}

struct VoteValidationEvidence {
    vrf_valid: bool,
    has_sortition_threshold: bool,
    sortition_threshold: u64,
    weight_calculated: bool,
    calculated_weight: u64,
    vrf_output: [u8; VRF_OUTPUT_BYTES],
}

fn validation_from_inspection(
    inspection: PbftCanonicalVoteInspection,
    status: PbftVoteValidationStatus,
    error_code: &'static str,
    evidence: VoteValidationEvidence,
) -> PbftCanonicalVoteValidation {
    let VoteValidationEvidence {
        vrf_valid,
        has_sortition_threshold,
        sortition_threshold,
        weight_calculated,
        calculated_weight,
        vrf_output,
    } = evidence;

    let rejected = !matches!(
        status,
        PbftVoteValidationStatus::Pending | PbftVoteValidationStatus::Valid
    );
    PbftCanonicalVoteValidation {
        status,
        error_code,
        accepted: status == PbftVoteValidationStatus::Valid,
        rejected,
        mark_validated_replay: status != PbftVoteValidationStatus::InvalidVoteType,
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
        vrf_valid,
        has_sortition_threshold,
        sortition_threshold,
        weight_calculated,
        calculated_weight,
        vrf_output,
    }
}

fn validation_from_plan(
    inspection: PbftCanonicalVoteInspection,
    plan: PbftVoteValidationPlan,
    error_code: &'static str,
    evidence: VoteValidationEvidence,
) -> PbftCanonicalVoteValidation {
    let VoteValidationEvidence {
        vrf_valid,
        has_sortition_threshold,
        sortition_threshold,
        weight_calculated,
        calculated_weight,
        vrf_output,
    } = evidence;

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
        vrf_valid,
        has_sortition_threshold: has_sortition_threshold || plan.has_sortition_threshold,
        sortition_threshold: if has_sortition_threshold {
            sortition_threshold
        } else {
            plan.sortition_threshold
        },
        weight_calculated,
        calculated_weight,
        vrf_output,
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
