//! Native PBFT vote generation and FinalChain lookup fact types.
//!
//! This module is composition-first by design: FinalChain-facing fact queries are
//! represented as typed request/result values and resolved in `PbftService` at the
//! service boundary. Rust-only generation remains deterministic byte/fact
//! construction with no live vote object, storage write, or replay-cache mutation.

mod wallet_facts;
pub use wallet_facts::{
    PbftFinalChainDposAddressVoteFact, PbftFinalChainDposTotalVoteCountFacts,
    PbftFinalChainDposTotalVoteCountRequest, PbftFinalChainDposWalletAggregateVoteCountFacts,
    PbftFinalChainDposWalletAggregateVoteCountRequest,
    PbftFinalChainDposWalletEligibilityBatchFacts, PbftFinalChainDposWalletEligibilityBatchRequest,
    PbftFinalChainDposWalletEligibilityFacts, PbftFinalChainDposWalletEligibilityRequest,
    PbftFinalChainFact,
};

use anyhow::{Context, Result, anyhow};
use ethereum_types::{H160, H256};
use k256::ecdsa::SigningKey;
use rlp::RlpStream;
use rustaxa_types::FinalChainBlockNumber;
use rustaxa_vdf::vrf::{
    self, VRF_OUTPUT_BYTES, VRF_PROOF_BYTES, VRF_PUBLIC_KEY_BYTES, VRF_SECRET_KEY_BYTES,
};

use crate::pbft_vote_validation::{
    calculate_pbft_vote_weight, legacy_pbft_vote_signed_hash, legacy_pbft_vote_signing_hash,
    legacy_vrf_message_rlp, pbft_vote_sortition_threshold,
};
use crate::verified_votes::PbftVoteType;
use rustaxa_types::keccak256;

/// Status for a local PBFT vote generation attempt.
///
/// Statuses are returned in the generation result instead of bridge errors for
/// expected consensus outcomes such as zero local stake or zero sortition
/// weight. Bridge/internal errors remain reserved for malformed call shapes.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftVoteGenerationStatus {
    /// The vote payload was generated and accepted.
    Generated,
    /// The supplied vote-type value or type/step pairing is invalid.
    InvalidVoteType,
    /// The node secret does not derive the expected voter address.
    NodeSecretMismatch,
    /// The VRF secret does not derive the expected VRF public key.
    VrfSecretMismatch,
    /// Weighted generation was requested with zero voter stake.
    ZeroStake,
    /// Weighted generation was requested with zero total DPoS votes.
    ZeroTotalDpos,
    /// Weighted generation completed, but the generated sortition weight is zero.
    ZeroWeight,
}

impl PbftVoteGenerationStatus {
    /// Stable numeric status used by the CXX bridge.
    #[must_use]
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Generated => 0,
            Self::InvalidVoteType => 1,
            Self::NodeSecretMismatch => 2,
            Self::VrfSecretMismatch => 3,
            Self::ZeroStake => 4,
            Self::ZeroTotalDpos => 5,
            Self::ZeroWeight => 6,
        }
    }
}

/// Caller-supplied facts for local PBFT vote generation.
///
/// Inputs:
/// - `block_hash`, `vote_type`, `period`, `round`, and `step` define the vote.
/// - `node_secret` signs `PbftVote::sha3(false)`.
/// - `vrf_secret` creates the PBFT sortition proof for `[period, round, step]`.
/// - Expected voter/VRF public facts let Rust catch wallet mismatch before
///   returning a payload to the C++ sidecar layer.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftVoteGenerationInput {
    pub block_hash: H256,
    pub vote_type: PbftVoteType,
    pub period: u64,
    pub round: u64,
    pub step: u64,
    pub node_secret: [u8; 32],
    pub vrf_secret: [u8; VRF_SECRET_KEY_BYTES],
    pub expected_voter: H160,
    pub expected_vrf_public_key: [u8; VRF_PUBLIC_KEY_BYTES],
}

/// Secret-free identity and consensus coordinates for staged vote generation.
///
/// The enclosing application resolves `wallet_index` to a host-held key. Rust
/// receives only public identity, requests a VRF proof and signature in two
/// stages, and validates both before constructing canonical vote bytes.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftVoteGenerationPublicInput {
    pub wallet_index: u64,
    pub block_hash: H256,
    pub vote_type: PbftVoteType,
    pub period: u64,
    pub round: u64,
    pub step: u64,
    pub voter: H160,
    pub voter_public_key: [u8; 64],
    pub vrf_public_key: [u8; VRF_PUBLIC_KEY_BYTES],
}

/// First staged request containing the exact message the host must prove.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftVoteVrfRequest {
    pub input: PbftVoteGenerationPublicInput,
    pub message: Vec<u8>,
}

/// Secret-free signing stage produced after native VRF verification/sortition.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftVoteSigningRequest {
    pub input: PbftVoteGenerationPublicInput,
    pub vrf_proof: [u8; VRF_PROOF_BYTES],
    pub vrf_output: [u8; VRF_OUTPUT_BYTES],
    pub signing_hash: H256,
    pub has_weight: bool,
    pub weight: u64,
    vrf_sortition_rlp: Vec<u8>,
}

/// Optional DPoS facts required when generating a weighted storage payload.
///
/// The facts are read by the caller from FinalChain. Rust uses them only to
/// choose the legacy sortition threshold and calculate the embedded vote
/// weight.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PbftVoteWeightFacts {
    pub voter_dpos_vote_count: u64,
    pub total_dpos_vote_count: u64,
    pub committee_size: u64,
    pub number_of_proposers: u64,
}

/// Canonical Rust-generated PBFT vote payload and derived facts.
///
/// `vote_rlp` is `PbftVote::rlp(true, false)` for unweighted generation and
/// `PbftVote::rlp(true, true)` for weighted generation. `vote_hash` always
/// identifies the unweighted signed vote, matching legacy C++ hash semantics.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftGeneratedVote {
    pub status: PbftVoteGenerationStatus,
    pub error_code: &'static str,
    pub accepted: bool,
    pub vote_hash: H256,
    pub signing_hash: H256,
    pub block_hash: H256,
    pub voter: H160,
    pub voter_public_key: [u8; 64],
    pub vrf_public_key: [u8; VRF_PUBLIC_KEY_BYTES],
    pub vrf_proof: [u8; VRF_PROOF_BYTES],
    pub vrf_output: [u8; VRF_OUTPUT_BYTES],
    pub period: u64,
    pub round: u64,
    pub step: u64,
    pub vote_type: PbftVoteType,
    pub has_weight: bool,
    pub weight: u64,
    pub vote_rlp: Vec<u8>,
}

/// Generates a signed canonical PBFT vote without embedded weight.
///
/// This is side-effect free. Invalid consensus inputs are returned as
/// non-accepted statuses; malformed cryptographic secret shapes are bridge
/// errors because they indicate caller misuse of the API.
pub fn generate_pbft_vote(input: PbftVoteGenerationInput) -> Result<PbftGeneratedVote> {
    generate_pbft_vote_inner(input, None)
}

/// Generates a signed PBFT vote and embeds the legacy calculated weight.
///
/// The returned `vote_rlp` contains the fourth weight field only when the
/// generation status is `Generated`. Zero stake, zero total DPoS votes, and
/// zero sortition weight return rejected statuses with empty payload bytes.
pub fn generate_pbft_vote_with_weight(
    input: PbftVoteGenerationInput,
    facts: PbftVoteWeightFacts,
) -> Result<PbftGeneratedVote> {
    generate_pbft_vote_inner(input, Some(facts))
}

/// Prepares the exact legacy VRF message for a public signing identity.
///
/// Invalid vote-type/step pairs and mismatched public address identities are
/// rejected before a host effect is issued. No secret material is accepted.
pub fn prepare_pbft_vote_vrf(input: PbftVoteGenerationPublicInput) -> Result<PbftVoteVrfRequest> {
    anyhow::ensure!(
        input.vote_type != PbftVoteType::Invalid
            && input.vote_type == pbft_vote_type_from_step(input.step),
        "PBFT_VOTE_GENERATION_INVALID_VOTE_TYPE"
    );
    anyhow::ensure!(
        address_from_public_key(&input.voter_public_key) == input.voter,
        "PBFT_VOTE_GENERATION_PUBLIC_IDENTITY_MISMATCH"
    );
    Ok(PbftVoteVrfRequest {
        message: legacy_vrf_message_rlp(input.period, input.round, input.step),
        input,
    })
}

/// Verifies a host VRF proof and prepares the exact PBFT signing digest.
///
/// DPoS facts are supplied after FinalChain reads. Zero stake, total stake, or
/// sortition weight return `Ok(None)` and deliberately issue no signing effect.
pub fn prepare_pbft_vote_signing(
    request: PbftVoteVrfRequest,
    vrf_proof: [u8; VRF_PROOF_BYTES],
    facts: PbftVoteWeightFacts,
) -> Result<Option<PbftVoteSigningRequest>> {
    let vrf_output =
        vrf::verify_output(&request.input.vrf_public_key, &vrf_proof, &request.message)?
            .ok_or_else(|| anyhow!("PBFT_VOTE_GENERATION_INVALID_VRF_PROOF"))?;
    if facts.voter_dpos_vote_count == 0 || facts.total_dpos_vote_count == 0 {
        return Ok(None);
    }
    let threshold = pbft_vote_sortition_threshold(
        facts.total_dpos_vote_count,
        request.input.vote_type,
        facts.committee_size,
        facts.number_of_proposers,
    )?;
    let weight = calculate_pbft_vote_weight(
        facts.voter_dpos_vote_count,
        facts.total_dpos_vote_count,
        threshold,
        &vrf_output,
        &request.input.voter_public_key,
    )?;
    if weight == 0 {
        return Ok(None);
    }
    let vrf_sortition_rlp = legacy_vrf_sortition_rlp(
        request.input.period,
        request.input.round,
        request.input.step,
        &vrf_proof,
    );
    let signing_hash = legacy_pbft_vote_signing_hash(request.input.block_hash, &vrf_sortition_rlp);
    Ok(Some(PbftVoteSigningRequest {
        input: request.input,
        vrf_proof,
        vrf_output,
        signing_hash,
        has_weight: true,
        weight,
        vrf_sortition_rlp,
    }))
}

/// Completes canonical weighted vote construction from a host signature.
///
/// The 65-byte recoverable signature must authenticate the public identity in
/// the preparation. Mismatch or malformed bytes fail without returning a vote.
pub fn complete_pbft_vote_signing(
    request: PbftVoteSigningRequest,
    signature: Vec<u8>,
) -> Result<PbftGeneratedVote> {
    let signature: [u8; 65] = signature
        .try_into()
        .map_err(|_| anyhow!("PBFT_VOTE_GENERATION_INVALID_SIGNATURE_LENGTH"))?;
    let vote_rlp = legacy_pbft_vote_rlp(
        request.input.block_hash,
        &request.vrf_sortition_rlp,
        &signature,
        request.has_weight,
        request.weight,
    );
    let inspection = crate::pbft_vote_validation::inspect_canonical_pbft_vote(&vote_rlp)?;
    anyhow::ensure!(
        inspection.signature_valid
            && inspection.recovered_public_key == request.input.voter_public_key
            && inspection.recovered_voter == request.input.voter
            && inspection.signing_hash == request.signing_hash,
        "PBFT_VOTE_GENERATION_SIGNATURE_IDENTITY_MISMATCH"
    );
    Ok(PbftGeneratedVote {
        status: PbftVoteGenerationStatus::Generated,
        error_code: "",
        accepted: true,
        vote_hash: inspection.vote_hash,
        signing_hash: request.signing_hash,
        block_hash: request.input.block_hash,
        voter: request.input.voter,
        voter_public_key: request.input.voter_public_key,
        vrf_public_key: request.input.vrf_public_key,
        vrf_proof: request.vrf_proof,
        vrf_output: request.vrf_output,
        period: request.input.period,
        round: request.input.round,
        step: request.input.step,
        vote_type: request.input.vote_type,
        has_weight: request.has_weight,
        weight: request.weight,
        vote_rlp,
    })
}

fn generate_pbft_vote_inner(
    input: PbftVoteGenerationInput,
    weight_facts: Option<PbftVoteWeightFacts>,
) -> Result<PbftGeneratedVote> {
    if input.vote_type == PbftVoteType::Invalid
        || input.vote_type != pbft_vote_type_from_step(input.step)
    {
        return Ok(rejected(
            PbftVoteGenerationStatus::InvalidVoteType,
            "PBFT_VOTE_GENERATION_INVALID_VOTE_TYPE",
            input,
        ));
    }

    let signing_key = SigningKey::from_slice(&input.node_secret)
        .context("PBFT vote generation node secret is not a valid secp256k1 secret")?;
    let voter_public_key = public_key_from_signing_key(&signing_key);
    let voter = address_from_public_key(&voter_public_key);
    if voter != input.expected_voter {
        return Ok(rejected(
            PbftVoteGenerationStatus::NodeSecretMismatch,
            "PBFT_VOTE_GENERATION_NODE_SECRET_MISMATCH",
            input,
        ));
    }

    let vrf_public_key = vrf::public_key_from_secret(&input.vrf_secret)?;
    if vrf_public_key != input.expected_vrf_public_key {
        return Ok(rejected(
            PbftVoteGenerationStatus::VrfSecretMismatch,
            "PBFT_VOTE_GENERATION_VRF_SECRET_MISMATCH",
            input,
        ));
    }

    let vrf_message = legacy_vrf_message_rlp(input.period, input.round, input.step);
    let vrf_proof = vrf::prove(&input.vrf_secret, &vrf_message)?;
    let vrf_output = vrf::verify_output(&vrf_public_key, &vrf_proof, &vrf_message)?
        .ok_or_else(|| anyhow!("PBFT vote generation created an unverifiable VRF proof"))?;
    let vrf_sortition_rlp =
        legacy_vrf_sortition_rlp(input.period, input.round, input.step, &vrf_proof);
    let signing_hash = legacy_pbft_vote_signing_hash(input.block_hash, &vrf_sortition_rlp);
    let signature = sign_hash(&signing_key, signing_hash)?;
    let vote_hash = legacy_pbft_vote_signed_hash(input.block_hash, &vrf_sortition_rlp, &signature);

    let (has_weight, weight) = if let Some(facts) = weight_facts {
        if facts.voter_dpos_vote_count == 0 {
            return Ok(rejected_with_facts(
                PbftVoteGenerationStatus::ZeroStake,
                "PBFT_VOTE_GENERATION_ZERO_STAKE",
                input,
                voter,
                voter_public_key,
                vrf_public_key,
                vrf_proof,
                vrf_output,
                signing_hash,
                vote_hash,
            ));
        }
        if facts.total_dpos_vote_count == 0 {
            return Ok(rejected_with_facts(
                PbftVoteGenerationStatus::ZeroTotalDpos,
                "PBFT_VOTE_GENERATION_ZERO_TOTAL_DPOS",
                input,
                voter,
                voter_public_key,
                vrf_public_key,
                vrf_proof,
                vrf_output,
                signing_hash,
                vote_hash,
            ));
        }

        let threshold = pbft_vote_sortition_threshold(
            facts.total_dpos_vote_count,
            input.vote_type,
            facts.committee_size,
            facts.number_of_proposers,
        )?;
        let weight = calculate_pbft_vote_weight(
            facts.voter_dpos_vote_count,
            facts.total_dpos_vote_count,
            threshold,
            &vrf_output,
            &voter_public_key,
        )?;
        if weight == 0 {
            return Ok(rejected_with_facts(
                PbftVoteGenerationStatus::ZeroWeight,
                "PBFT_VOTE_GENERATION_ZERO_WEIGHT",
                input,
                voter,
                voter_public_key,
                vrf_public_key,
                vrf_proof,
                vrf_output,
                signing_hash,
                vote_hash,
            ));
        }
        (true, weight)
    } else {
        (false, 0)
    };

    Ok(PbftGeneratedVote {
        status: PbftVoteGenerationStatus::Generated,
        error_code: "",
        accepted: true,
        vote_hash,
        signing_hash,
        block_hash: input.block_hash,
        voter,
        voter_public_key,
        vrf_public_key,
        vrf_proof,
        vrf_output,
        period: input.period,
        round: input.round,
        step: input.step,
        vote_type: input.vote_type,
        has_weight,
        weight,
        vote_rlp: legacy_pbft_vote_rlp(
            input.block_hash,
            &vrf_sortition_rlp,
            &signature,
            has_weight,
            weight,
        ),
    })
}

fn rejected(
    status: PbftVoteGenerationStatus,
    error_code: &'static str,
    input: PbftVoteGenerationInput,
) -> PbftGeneratedVote {
    rejected_with_facts(
        status,
        error_code,
        input,
        H160::zero(),
        [0; 64],
        [0; VRF_PUBLIC_KEY_BYTES],
        [0; VRF_PROOF_BYTES],
        [0; VRF_OUTPUT_BYTES],
        H256::zero(),
        H256::zero(),
    )
}

#[allow(clippy::too_many_arguments)]
fn rejected_with_facts(
    status: PbftVoteGenerationStatus,
    error_code: &'static str,
    input: PbftVoteGenerationInput,
    voter: H160,
    voter_public_key: [u8; 64],
    vrf_public_key: [u8; VRF_PUBLIC_KEY_BYTES],
    vrf_proof: [u8; VRF_PROOF_BYTES],
    vrf_output: [u8; VRF_OUTPUT_BYTES],
    signing_hash: H256,
    vote_hash: H256,
) -> PbftGeneratedVote {
    PbftGeneratedVote {
        status,
        error_code,
        accepted: false,
        vote_hash,
        signing_hash,
        block_hash: input.block_hash,
        voter,
        voter_public_key,
        vrf_public_key,
        vrf_proof,
        vrf_output,
        period: input.period,
        round: input.round,
        step: input.step,
        vote_type: input.vote_type,
        has_weight: false,
        weight: 0,
        vote_rlp: Vec::new(),
    }
}

fn legacy_vrf_sortition_rlp(
    period: u64,
    round: u64,
    step: u64,
    proof: &[u8; VRF_PROOF_BYTES],
) -> Vec<u8> {
    let mut stream = RlpStream::new_list(4);
    stream.append(&period);
    stream.append(&round);
    stream.append(&step);
    stream.append(&proof.as_slice());
    stream.out().to_vec()
}

fn legacy_pbft_vote_rlp(
    block_hash: H256,
    vrf_sortition_rlp: &[u8],
    signature: &[u8; 65],
    has_weight: bool,
    weight: u64,
) -> Vec<u8> {
    let mut stream = RlpStream::new_list(if has_weight { 4 } else { 3 });
    stream.append(&block_hash);
    stream.append(&vrf_sortition_rlp);
    stream.append(&signature.as_slice());
    if has_weight {
        stream.append(&weight);
    }
    stream.out().to_vec()
}

fn sign_hash(signing_key: &SigningKey, signing_hash: H256) -> Result<[u8; 65]> {
    let (signature, recovery_id) = signing_key
        .sign_prehash_recoverable(signing_hash.as_bytes())
        .context("PBFT vote generation failed to sign vote hash")?;
    let signature_bytes = signature.to_bytes();
    let mut out = [0_u8; 65];
    out[..64].copy_from_slice(&signature_bytes);
    out[64] = recovery_id.to_byte();
    Ok(out)
}

fn public_key_from_signing_key(signing_key: &SigningKey) -> [u8; 64] {
    let encoded = signing_key.verifying_key().to_encoded_point(false);
    let mut out = [0_u8; 64];
    out.copy_from_slice(&encoded.as_bytes()[1..]);
    out
}

fn address_from_public_key(public_key: &[u8; 64]) -> H160 {
    let public_key_hash = keccak256(public_key);
    H160::from_slice(&public_key_hash.as_bytes()[12..])
}

fn pbft_vote_type_from_step(step: u64) -> PbftVoteType {
    match step {
        0 => PbftVoteType::Invalid,
        1 => PbftVoteType::Propose,
        2 => PbftVoteType::Soft,
        3 => PbftVoteType::Cert,
        _ => PbftVoteType::Next,
    }
}

#[cfg(test)]
mod tests;
