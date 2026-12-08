//! Verifies legacy sortition proofs and observes reached cryptographic checks.

use super::*;
use std::time::{Duration, Instant};

/// A cryptographic check reached during legacy sortition verification.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SortitionVerificationStage {
    Vrf,
    Vdf,
}

/// Receives the check, start time, elapsed time, and local result.
pub type SortitionVerificationObserver<'a> =
    &'a mut dyn FnMut(SortitionVerificationStage, Instant, Duration, bool);

/// Verifies the VRF proof, difficulty, and VDF proof of a decoded payload.
/// Returns invalid proofs as status data and invalid runtime parameters as errors.
pub fn verify_decoded_legacy_vdf_sortition(
    params: LegacySortitionParams,
    public_key: &[u8; VRF_PUBLIC_KEY_BYTES],
    sortition: &LegacyVdfSortition,
    vrf_input: &[u8],
    vdf_input: &[u8],
    vote_count: u64,
    total_vote_count: u64,
) -> Result<LegacyVdfSortitionVerification> {
    verify_decoded_legacy_vdf_sortition_observed(
        params,
        public_key,
        sortition,
        vrf_input,
        vdf_input,
        vote_count,
        total_vote_count,
        None,
    )
}

/// Verifies a decoded payload and optionally measures the reached cryptographic checks.
#[allow(
    clippy::too_many_arguments,
    reason = "Keep the complete legacy verification inputs and an optional observer."
)]
pub fn verify_decoded_legacy_vdf_sortition_observed(
    params: LegacySortitionParams,
    public_key: &[u8; VRF_PUBLIC_KEY_BYTES],
    sortition: &LegacyVdfSortition,
    vrf_input: &[u8],
    vdf_input: &[u8],
    vote_count: u64,
    total_vote_count: u64,
    mut observer: Option<SortitionVerificationObserver<'_>>,
) -> Result<LegacyVdfSortitionVerification> {
    let normalized_votes = normalized_vote_count(vote_count, total_vote_count)?;
    let vrf_started = observer.is_some().then(Instant::now);
    let vrf = verify_output(public_key, &sortition.vrf_proof, vrf_input);
    if let Some((observe, started)) = observer.as_deref_mut().zip(vrf_started) {
        observe(
            SortitionVerificationStage::Vrf,
            started,
            started.elapsed(),
            vrf.as_ref().is_ok_and(Option::is_some),
        );
    }
    let Some(vrf_output) = vrf? else {
        return Ok(verification_failure(
            LEGACY_SORTITION_STATUS_INVALID_VRF_PROOF,
            0,
            0,
            sortition.difficulty,
            [0_u8; VRF_OUTPUT_BYTES],
        ));
    };
    let vrf_threshold = threshold_from_output(&vrf_output, normalized_votes);
    let expected_difficulty = calculate_legacy_difficulty(params, vrf_threshold)?;
    if sortition.difficulty != expected_difficulty {
        return Ok(verification_failure(
            LEGACY_SORTITION_STATUS_DIFFICULTY_MISMATCH,
            vrf_threshold,
            expected_difficulty,
            sortition.difficulty,
            vrf_output,
        ));
    }

    let vdf_started = observer.is_some().then(Instant::now);
    let vdf = verify_sortition_vdf(
        sortition.difficulty,
        params.vdf_lambda_bound,
        vdf_input,
        LEGACY_ASCII_HEX_MODULUS,
        &sortition.vdf_proof,
        &sortition.vdf_output,
    );
    if let Some((observe, started)) = observer.zip(vdf_started) {
        observe(
            SortitionVerificationStage::Vdf,
            started,
            started.elapsed(),
            vdf,
        );
    }
    if !vdf {
        return Ok(verification_failure(
            LEGACY_SORTITION_STATUS_INVALID_VDF_PROOF,
            vrf_threshold,
            expected_difficulty,
            sortition.difficulty,
            vrf_output,
        ));
    }

    Ok(LegacyVdfSortitionVerification {
        ok: true,
        status: LEGACY_SORTITION_STATUS_VALID,
        vrf_output,
        vrf_threshold,
        expected_difficulty,
        actual_difficulty: sortition.difficulty,
    })
}
