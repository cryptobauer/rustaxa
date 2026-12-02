//! Validates proposer sortition and computes legacy vote weights.

use super::*;
use rustaxa_types::address_from_public_key;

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
#[derive(Clone, Eq, PartialEq)]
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

impl std::fmt::Debug for PbftProposerSortitionRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PbftProposerSortitionRequest")
            .field("pbft_period", &self.pbft_period)
            .field("pbft_round", &self.pbft_round)
            .field("number_of_proposers", &self.number_of_proposers)
            .field("expected_vrf_public_key", &self.expected_vrf_public_key)
            .field("voter_public_key", &self.voter_public_key)
            .field("expected_voter", &self.expected_voter)
            .finish_non_exhaustive()
    }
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
    input: PbftPublicProposerSortitionInput,
    message: Vec<u8>,
}

impl PbftPublicProposerVrfRequest {
    /// Canonical message for which the host must generate a VRF proof.
    pub fn message(&self) -> &[u8] {
        &self.message
    }

    /// Period used to select the DPoS state for this request.
    pub fn pbft_period(&self) -> u64 {
        self.input.pbft_period
    }

    /// Verified voter address used to look up stake.
    pub fn voter(&self) -> H160 {
        self.input.voter
    }
}

/// Prepares proposer VRF input without accepting secret material.
pub fn prepare_public_proposer_vrf(
    input: PbftPublicProposerSortitionInput,
) -> Result<PbftPublicProposerVrfRequest> {
    verify_proposer_identity(&input.voter_public_key, input.voter)?;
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
    screen_proposer_sortition(
        voter_dpos_vote_count,
        total_dpos_vote_count,
        number_of_proposers,
        &request.input.voter_public_key,
        || verify_proposer_proof(&request.input.vrf_public_key, &proof, &request.message),
    )
}

/// Caller request with validated proposer identity and canonical public key.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftProposerSortitionValidatedRequest {
    request: PbftProposerSortitionRequest,
}

impl PbftProposerSortitionValidatedRequest {
    /// Period used to select the DPoS state for this request.
    pub fn pbft_period(&self) -> u64 {
        self.request.pbft_period
    }

    /// Verified voter address used to look up stake.
    pub fn voter(&self) -> H160 {
        self.request.expected_voter
    }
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

    verify_proposer_identity(&request.voter_public_key, request.expected_voter)?;
    let vrf_public_key = vrf::public_key_from_secret(&request.vrf_secret)?;
    if vrf_public_key != request.expected_vrf_public_key {
        anyhow::bail!("PBFT_PROPOSER_SORTITION_INVALID_VRF_PUBLIC_KEY");
    }

    Ok(PbftProposerSortitionValidatedRequest { request })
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
    screen_proposer_sortition(
        voter_dpos_vote_count,
        total_dpos_vote_count,
        request.number_of_proposers,
        &request.voter_public_key,
        || {
            let message = legacy_vrf_message_rlp(request.pbft_period, request.pbft_round, 1);
            let proof = vrf::prove(&request.vrf_secret, &message)?;
            verify_proposer_proof(&request.expected_vrf_public_key, &proof, &message)
        },
    )
}

fn verify_proposer_proof(
    public_key: &[u8; VRF_PUBLIC_KEY_BYTES],
    proof: &[u8; VRF_PROOF_BYTES],
    message: &[u8],
) -> Result<[u8; VRF_OUTPUT_BYTES]> {
    vrf::verify_output(public_key, proof, message)?
        .ok_or_else(|| anyhow!("PBFT_PROPOSER_SORTITION_INVALID_VRF_OUTPUT"))
}

fn screen_proposer_sortition(
    voter_dpos_vote_count: u64,
    total_dpos_vote_count: u64,
    number_of_proposers: u64,
    voter_public_key: &[u8; RECOVERED_PUBLIC_KEY_BYTES],
    verified_output: impl FnOnce() -> Result<[u8; VRF_OUTPUT_BYTES]>,
) -> Result<PbftProposerSortitionResult> {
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

    let weight = calculate_pbft_vote_weight(
        voter_dpos_vote_count,
        total_dpos_vote_count,
        number_of_proposers.min(total_dpos_vote_count),
        &verified_output()?,
        voter_public_key,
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
    let target = match vote_type {
        PbftVoteType::Propose => number_of_proposers,
        PbftVoteType::Soft | PbftVoteType::Cert | PbftVoteType::Next => committee_size,
        PbftVoteType::Invalid => bail!("invalid PBFT vote type for sortition threshold"),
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

    let probability = threshold as f64 / total_dpos_vote_count as f64;
    if probability <= 0.0 {
        return Ok(0);
    }

    let hash = voter_index_hash(vrf_output, recovered_public_key, 0);
    binomial_weight(stake, probability, &hash)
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

/// Converts the big-endian hash as the legacy 20-decimal-digit MPFR backend
/// does. It adds 64-bit limbs from least to most significant at 68-bit
/// precision. The maximum 256-bit integer rounds to 2^256 at that precision.
fn hash_ratio(hash: &H256) -> f64 {
    let mut numerator = rug::Float::new(68);
    for (index, bytes) in hash.as_fixed_bytes().rchunks_exact(8).enumerate() {
        let limb = u64::from_be_bytes(bytes.try_into().expect("eight-byte limb"));
        numerator += rug::Float::with_val(68, limb) << (64 * index);
    }
    (numerator >> 256u32).to_f64()
}

/// Returns the first weight whose rounded binomial CDF reaches the hash.
/// A tie belongs to the lower weight, including when the CDF rounds to one.
pub(super) fn binomial_weight(stake: u64, probability: f64, hash: &H256) -> Result<u64> {
    ensure!(
        (0.0..=1.0).contains(&probability),
        "invalid PBFT probability"
    );

    if stake == 0 {
        return Ok(0);
    }
    let ratio = hash_ratio(hash);
    let (mut low, mut high) = (0, stake);
    while low < high {
        let mid = low + (high - low) / 2;
        let cumulative = super::binomial::cdf(stake as f64, probability, mid as f64);
        ensure!(cumulative.is_finite(), "PBFT binomial CDF failed");
        if ratio <= cumulative {
            high = mid;
        } else {
            low = mid + 1;
        }
    }
    Ok(low)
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

fn verify_proposer_identity(
    public_key: &[u8; RECOVERED_PUBLIC_KEY_BYTES],
    expected_voter: H160,
) -> Result<()> {
    use k256::ecdsa::VerifyingKey;

    let mut uncompressed = [0_u8; RECOVERED_PUBLIC_KEY_BYTES + 1];
    uncompressed[0] = 4;
    uncompressed[1..].copy_from_slice(public_key);
    VerifyingKey::from_sec1_bytes(&uncompressed)
        .map_err(|_| anyhow!("PBFT_PROPOSER_SORTITION_INVALID_VOTER_PUBLIC_KEY"))?;
    ensure!(
        address_from_public_key(public_key) == expected_voter,
        "PBFT_PROPOSER_SORTITION_INVALID_VOTER_IDENTITY"
    );
    Ok(())
}
