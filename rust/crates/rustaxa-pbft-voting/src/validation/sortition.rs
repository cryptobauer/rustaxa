//! Validates proposer sortition and computes legacy vote weights.

use super::*;

/// Deterministic status for locally generated proposer sortition screening.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftProposerSortitionStatus {
    /// More caller facts are required before the sortition can be accepted or rejected.
    Pending,
    /// The generated sortition has eligible stake and non-zero weight.
    Valid,
    /// The local proposer has zero eligible stake.
    ZeroStake,
    /// Sortition weight calculation completed but returned zero.
    ZeroWeight,
    /// FinalChain state is behind the requested proposer period.
    FutureDposState,
    /// The caller reported an unexpected sortition failure.
    UnknownError,
    /// Total eligible DPoS votes are zero.
    ZeroTotalDpos,
}

impl PbftProposerSortitionStatus {
    /// Stable numeric status used by CXX bridge payloads and tests.
    #[must_use]
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Pending => 0,
            Self::Valid => 1,
            Self::ZeroStake => 2,
            Self::ZeroWeight => 3,
            Self::FutureDposState => 4,
            Self::UnknownError => 5,
            Self::ZeroTotalDpos => 6,
        }
    }
}

/// Caller request for local proposer sortition generation and validation.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftProposerSortitionRequest {
    /// PBFT period used in vote payloads and for sortition threshold lookup.
    pub pbft_period: u64,
    /// PBFT round used in vote sortition input.
    pub pbft_round: u64,
    /// Proposal committee size used for proposal vote sortition.
    pub number_of_proposers: u64,
    /// VRF secret used to prove local proposer eligibility.
    pub vrf_secret: [u8; VRF_SECRET_KEY_BYTES],
    /// Expected VRF public key for local proposer wallet.
    pub expected_vrf_public_key: [u8; VRF_PUBLIC_KEY_BYTES],
    /// Uncompressed 64-byte secp256k1 voter public key provided by the caller.
    pub voter_public_key: [u8; RECOVERED_PUBLIC_KEY_BYTES],
    /// Expected proposer address.
    pub expected_voter: H160,
}

/// Public-identity proposer eligibility input for a host-held VRF key.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftPublicProposerSortitionInput {
    pub wallet_index: u64,
    pub pbft_period: u64,
    pub pbft_round: u64,
    pub vrf_public_key: [u8; VRF_PUBLIC_KEY_BYTES],
    pub voter_public_key: [u8; RECOVERED_PUBLIC_KEY_BYTES],
    pub voter: H160,
}

/// Exact host VRF request for proposer eligibility.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftPublicProposerVrfRequest {
    pub input: PbftPublicProposerSortitionInput,
    pub message: Vec<u8>,
}

/// Prepares proposer VRF input without accepting secret material.
pub fn prepare_public_proposer_vrf(
    input: PbftPublicProposerSortitionInput,
) -> Result<PbftPublicProposerVrfRequest> {
    let key = verify_and_canonicalize_uncompressed_public_key(&input.voter_public_key)?;
    anyhow::ensure!(
        address_from_recovered_public_key(&key) == input.voter,
        "PBFT_PROPOSER_SORTITION_INVALID_VOTER_IDENTITY"
    );
    Ok(PbftPublicProposerVrfRequest {
        message: legacy_vrf_message_rlp(input.pbft_period, input.pbft_round, 1),
        input,
    })
}

/// Verifies a host proof and screens public proposer eligibility.
pub fn complete_public_proposer_sortition(
    request: PbftPublicProposerVrfRequest,
    proof: [u8; VRF_PROOF_BYTES],
    voter_dpos_vote_count: u64,
    total_dpos_vote_count: u64,
    number_of_proposers: u64,
) -> Result<PbftProposerSortitionResult> {
    anyhow::ensure!(
        number_of_proposers > 0,
        "PBFT_PROPOSER_SORTITION_ZERO_PROPOSER_COUNT"
    );
    if voter_dpos_vote_count == 0 {
        return Ok(PbftProposerSortitionResult::rejected(
            PbftProposerSortitionStatus::ZeroStake,
        ));
    }
    if total_dpos_vote_count == 0 {
        return Ok(PbftProposerSortitionResult::rejected(
            PbftProposerSortitionStatus::ZeroTotalDpos,
        ));
    }
    let output = vrf::verify_output(&request.input.vrf_public_key, &proof, &request.message)?
        .ok_or_else(|| anyhow!("PBFT_PROPOSER_SORTITION_INVALID_VRF_OUTPUT"))?;
    let weight = calculate_pbft_vote_weight(
        voter_dpos_vote_count,
        total_dpos_vote_count,
        number_of_proposers.min(total_dpos_vote_count),
        &output,
        &request.input.voter_public_key,
    )?;
    Ok(if weight == 0 {
        PbftProposerSortitionResult::rejected(PbftProposerSortitionStatus::ZeroWeight)
    } else {
        PbftProposerSortitionResult::accepted()
    })
}

/// Caller request with validated proposer identity and canonical public key.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftProposerSortitionValidatedRequest {
    /// Original requester context used for proposal sortition math.
    pub request: PbftProposerSortitionRequest,
    /// Canonical 64-byte uncompressed secp256k1 key derived from `voter_public_key`.
    pub verified_voter_public_key: [u8; RECOVERED_PUBLIC_KEY_BYTES],
}

/// Deterministic validation result for local proposer sortition.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PbftProposerSortitionResult {
    /// Decision status for the local proposer-sortition attempt.
    pub status: PbftProposerSortitionStatus,
    /// Stable error code for bridge/log consumers.
    pub error_code: &'static str,
    /// Whether the local proposer sortition is accepted.
    pub accepted: bool,
}

impl PbftProposerSortitionResult {
    /// Builds a typed terminal rejection with its stable bridge error code.
    ///
    /// `status` must describe a rejection; callers are responsible for not passing `Pending` or `Valid`.
    pub fn rejected(status: PbftProposerSortitionStatus) -> Self {
        Self {
            status,
            error_code: proposer_sortition_error_code(status),
            accepted: false,
        }
    }

    /// Builds the terminal accepted result for a non-zero proposer weight.
    pub fn accepted() -> Self {
        Self {
            status: PbftProposerSortitionStatus::Valid,
            error_code: "",
            accepted: true,
        }
    }
}

/// Generates and validates local proposer-sortition outcomes from read-only facts.
///
/// This helper validates caller-provided cryptographic identity, derives VRF
/// output for `[period, round, 1]`, and runs legacy proposer weight
/// calculation. It does not read FinalChain or retain service handles.
pub fn generate_and_validate_proposer_sortition(
    request: PbftProposerSortitionRequest,
    voter_dpos_vote_count: u64,
    total_dpos_vote_count: u64,
) -> Result<PbftProposerSortitionResult> {
    let request = prepare_and_validate_pbft_proposer_sortition_request(request)?;
    generate_and_validate_proposer_sortition_with_prepared_request(
        request,
        voter_dpos_vote_count,
        total_dpos_vote_count,
    )
}

/// Validates local identity, configuration, and static VRF material before reading external facts.
///
/// Returns a prepared request containing the canonical voter key. Invalid or mismatched voter/VRF identities and a
/// zero proposer committee size are returned as errors; this function performs no FinalChain reads.
pub fn prepare_and_validate_pbft_proposer_sortition_request(
    request: PbftProposerSortitionRequest,
) -> Result<PbftProposerSortitionValidatedRequest> {
    if request.number_of_proposers == 0 {
        anyhow::bail!("PBFT_PROPOSER_SORTITION_ZERO_PROPOSER_COUNT");
    }

    let verified_voter_public_key =
        verify_and_canonicalize_uncompressed_public_key(&request.voter_public_key)?;
    let derived_voter = address_from_recovered_public_key(&verified_voter_public_key);
    if derived_voter != request.expected_voter {
        anyhow::bail!("PBFT_PROPOSER_SORTITION_INVALID_VOTER_IDENTITY");
    }

    let vrf_public_key = vrf::public_key_from_secret(&request.vrf_secret)?;
    if vrf_public_key != request.expected_vrf_public_key {
        anyhow::bail!("PBFT_PROPOSER_SORTITION_INVALID_VRF_PUBLIC_KEY");
    }

    Ok(PbftProposerSortitionValidatedRequest {
        request,
        verified_voter_public_key,
    })
}

/// Generates and screens proposer sortition after static request validation.
///
/// The caller supplies the exact voter and total DPoS counts for the request period. Zero stake, zero total stake, and
/// zero calculated weight are typed rejections. VRF generation/verification or weight-calculation failures are returned
/// as errors. The prepared identity invariant is trusted and no external state is read or retained.
pub fn generate_and_validate_proposer_sortition_with_prepared_request(
    prepared_request: PbftProposerSortitionValidatedRequest,
    voter_dpos_vote_count: u64,
    total_dpos_vote_count: u64,
) -> Result<PbftProposerSortitionResult> {
    let request = prepared_request.request;
    let verified_voter_public_key = prepared_request.verified_voter_public_key;
    let vrf_public_key = request.expected_vrf_public_key;
    debug_assert_eq!(
        address_from_recovered_public_key(&verified_voter_public_key),
        request.expected_voter
    );

    if voter_dpos_vote_count == 0 {
        return Ok(PbftProposerSortitionResult::rejected(
            PbftProposerSortitionStatus::ZeroStake,
        ));
    }

    if total_dpos_vote_count == 0 {
        return Ok(PbftProposerSortitionResult::rejected(
            PbftProposerSortitionStatus::ZeroTotalDpos,
        ));
    }

    let sortition_threshold = request.number_of_proposers.min(total_dpos_vote_count);
    let vrf_message = legacy_vrf_message_rlp(request.pbft_period, request.pbft_round, 1);
    let vrf_proof = vrf::prove(&request.vrf_secret, &vrf_message)?;
    let vrf_output = vrf::verify_output(&vrf_public_key, &vrf_proof, &vrf_message)?
        .ok_or_else(|| anyhow!("PBFT_PROPOSER_SORTITION_INVALID_VRF_OUTPUT"))?;

    let weight = calculate_pbft_vote_weight(
        voter_dpos_vote_count,
        total_dpos_vote_count,
        sortition_threshold,
        &vrf_output,
        &verified_voter_public_key,
    )?;
    if weight == 0 {
        return Ok(PbftProposerSortitionResult::rejected(
            PbftProposerSortitionStatus::ZeroWeight,
        ));
    }

    Ok(PbftProposerSortitionResult::accepted())
}

/// Computes the PBFT sortition threshold for a vote type and total DPoS votes.
///
/// Proposal votes use `number_of_proposers`; soft, cert, and next votes use
/// `committee_size`. In all cases the value is clamped by
/// `total_dpos_vote_count`, matching the legacy consensus rule.
pub fn pbft_vote_sortition_threshold(
    total_dpos_vote_count: u64,
    vote_type: PbftVoteType,
    committee_size: u64,
    number_of_proposers: u64,
) -> Result<u64> {
    if matches!(vote_type, PbftVoteType::Invalid) {
        return Err(anyhow!("invalid PBFT vote type for sortition threshold"));
    }

    let target = match vote_type {
        PbftVoteType::Propose => number_of_proposers,
        PbftVoteType::Soft | PbftVoteType::Cert | PbftVoteType::Next => committee_size,
        PbftVoteType::Invalid => unreachable!(),
    };
    Ok(target.min(total_dpos_vote_count))
}

/// Calculates the legacy PBFT vote weight from DPoS facts and VRF output.
///
/// The public-key input is the 64-byte uncompressed secp256k1 key without the
/// `0x04` prefix. It mirrors C++ `VrfPbftSortition::calculateWeight`.
pub(crate) fn calculate_pbft_vote_weight(
    stake: u64,
    total_dpos_vote_count: u64,
    threshold: u64,
    vrf_output: &[u8; VRF_OUTPUT_BYTES],
    recovered_public_key: &[u8; RECOVERED_PUBLIC_KEY_BYTES],
) -> Result<u64> {
    if stake == 0 {
        return Ok(0);
    }
    if total_dpos_vote_count == 0 {
        bail!("PBFT vote weight cannot be calculated with zero total DPoS vote count");
    }

    let voter_index_hash = voter_index_hash(vrf_output, recovered_public_key, 0);
    Ok(binomial_weight(
        stake,
        total_dpos_vote_count,
        threshold,
        &voter_index_hash,
    ))
}

fn voter_index_hash(
    vrf_output: &[u8; VRF_OUTPUT_BYTES],
    recovered_public_key: &[u8; RECOVERED_PUBLIC_KEY_BYTES],
    index: u64,
) -> H256 {
    let mut stream = RlpStream::new_list(3);
    stream.append(&vrf_output.as_slice());
    stream.append(&recovered_public_key.as_slice());
    stream.append(&index);
    keccak256(&stream.out())
}

fn binomial_weight(stake: u64, total_dpos_vote_count: u64, threshold: u64, hash: &H256) -> u64 {
    if stake == 0 {
        return 0;
    }

    let probability = threshold as f64 / total_dpos_vote_count as f64;
    if probability <= 0.0 {
        return 0;
    }
    if probability >= 1.0 {
        return stake;
    }

    let ratio = hash_ratio(hash.as_bytes());
    let mut probability_mass = (1.0 - probability).powf(stake as f64);
    let mut cumulative = probability_mass;
    for j in 0..stake {
        if ratio <= cumulative {
            return j;
        }
        let next = j + 1;
        probability_mass *=
            ((stake - j) as f64 / next as f64) * (probability / (1.0 - probability));
        cumulative += probability_mass;
    }

    stake
}

fn hash_ratio(hash: &[u8]) -> f64 {
    let mut ratio = 0.0;
    let mut factor = 1.0 / 256.0;
    for byte in hash {
        ratio += f64::from(*byte) * factor;
        factor /= 256.0;
    }
    ratio
}

const fn proposer_sortition_error_code(status: PbftProposerSortitionStatus) -> &'static str {
    match status {
        PbftProposerSortitionStatus::Pending | PbftProposerSortitionStatus::Valid => "",
        PbftProposerSortitionStatus::ZeroStake => "PBFT_PROPOSER_SORTITION_ZERO_STAKE",
        PbftProposerSortitionStatus::ZeroWeight => "PBFT_PROPOSER_SORTITION_ZERO_WEIGHT",
        PbftProposerSortitionStatus::FutureDposState => "PBFT_PROPOSER_SORTITION_FUTURE_DPOS_STATE",
        PbftProposerSortitionStatus::ZeroTotalDpos => "PBFT_PROPOSER_SORTITION_ZERO_TOTAL_DPOS",
        PbftProposerSortitionStatus::UnknownError => "PBFT_PROPOSER_SORTITION_UNKNOWN_ERROR",
    }
}

fn verify_and_canonicalize_uncompressed_public_key(
    public_key: &[u8; RECOVERED_PUBLIC_KEY_BYTES],
) -> Result<[u8; RECOVERED_PUBLIC_KEY_BYTES]> {
    use k256::ecdsa::VerifyingKey;

    let mut uncompressed = [0_u8; RECOVERED_PUBLIC_KEY_BYTES + 1];
    uncompressed[0] = 4;
    uncompressed[1..].copy_from_slice(public_key);
    let verifying_key = VerifyingKey::from_sec1_bytes(&uncompressed)
        .map_err(|_| anyhow!("PBFT_PROPOSER_SORTITION_INVALID_VOTER_PUBLIC_KEY"))?;
    let encoded = verifying_key.to_encoded_point(false);
    let encoded_bytes = encoded.as_bytes();
    let mut canonical = [0_u8; RECOVERED_PUBLIC_KEY_BYTES];
    canonical.copy_from_slice(&encoded_bytes[1..]);
    Ok(canonical)
}

fn address_from_recovered_public_key(public_key: &[u8; RECOVERED_PUBLIC_KEY_BYTES]) -> H160 {
    let public_key_hash = keccak256(public_key);
    H160::from_slice(&public_key_hash.as_bytes()[12..])
}
