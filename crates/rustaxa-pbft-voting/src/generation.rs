//! Generate and sign canonical PBFT votes from supplied wallet and stake facts.
//! The staged API accepts a VRF proof and signature from the caller.

use k256::ecdsa::signature::hazmat::PrehashSigner;
use std::fmt;

use anyhow::{Context, Result, anyhow};
use ethereum_types::{H160, H256};
use k256::ecdsa::SigningKey;
use rlp::RlpStream;
use rustaxa_vdf::vrf::{
    self, VRF_OUTPUT_BYTES, VRF_PROOF_BYTES, VRF_PUBLIC_KEY_BYTES, VRF_SECRET_KEY_BYTES,
};

use super::PbftVoteType;
use super::validation::{
    calculate_pbft_vote_weight, legacy_pbft_vote_rlp, legacy_pbft_vote_signed_hash,
    legacy_pbft_vote_signing_hash, legacy_vrf_message_rlp, pbft_vote_sortition_threshold,
};
use rustaxa_types::{address_from_public_key, keccak256, recover_public_key};

/// Status for a local PBFT vote generation attempt.
///
/// The result records expected outcomes, including zero stake and zero sortition
/// weight. Cryptographic failures and invalid stake facts return an error.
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
    /// Returns the stable numeric status.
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
/// The node key signs the block hash and the encoded sortition. The VRF key
/// proves the period, round, and step. Generation checks both wallet identities.
/// Debug output omits both secrets.
#[derive(Clone, Eq, PartialEq)]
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

impl fmt::Debug for PbftVoteGenerationInput {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PbftVoteGenerationInput")
            .field("block_hash", &self.block_hash)
            .field("vote_type", &self.vote_type)
            .field("period", &self.period)
            .field("round", &self.round)
            .field("step", &self.step)
            .field("expected_voter", &self.expected_voter)
            .field("expected_vrf_public_key", &self.expected_vrf_public_key)
            .finish_non_exhaustive()
    }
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
    input: PbftVoteGenerationPublicInput,
    message: Vec<u8>,
}

impl PbftVoteVrfRequest {
    /// Returns the identity and vote coordinates used to prepare the message.
    pub fn input(&self) -> &PbftVoteGenerationPublicInput {
        &self.input
    }

    /// Returns the RLP message for the host VRF operation.
    pub fn message(&self) -> &[u8] {
        &self.message
    }
}

/// Verified sortition facts and the digest for the host signature.
/// Preparation returns this request only for a selected vote with positive weight.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftVoteSigningRequest {
    input: PbftVoteGenerationPublicInput,
    vrf_proof: [u8; VRF_PROOF_BYTES],
    vrf_output: [u8; VRF_OUTPUT_BYTES],
    signing_hash: H256,
    weight: u64,
    vrf_sortition_rlp: Vec<u8>,
}

impl PbftVoteSigningRequest {
    /// Returns the digest that the selected voter must sign.
    pub fn signing_hash(&self) -> H256 {
        self.signing_hash
    }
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

impl PbftVoteWeightFacts {
    fn vote_weight(
        self,
        vote_type: PbftVoteType,
        output: &[u8; VRF_OUTPUT_BYTES],
        voter_key: &[u8; 64],
    ) -> Result<u64> {
        let threshold = pbft_vote_sortition_threshold(
            self.total_dpos_vote_count,
            vote_type,
            self.committee_size,
            self.number_of_proposers,
        )?;
        calculate_pbft_vote_weight(
            self.voter_dpos_vote_count,
            self.total_dpos_vote_count,
            threshold,
            output,
            voter_key,
        )
    }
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

impl PbftGeneratedVote {
    fn reject_weight(mut self, status: PbftVoteGenerationStatus, error_code: &'static str) -> Self {
        self.status = status;
        self.error_code = error_code;
        self.accepted = false;
        self.vote_rlp = Vec::new();
        self
    }
}

/// Generates a signed canonical PBFT vote without embedded weight.
///
/// An invalid vote type or wallet mismatch returns a rejected vote.
/// A cryptographic failure returns an error.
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
            && input.vote_type == PbftVoteType::from_step(input.step),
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
    let weight = facts.vote_weight(
        request.input.vote_type,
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
    anyhow::ensure!(
        recover_public_key(&signature, &request.signing_hash)
            == Some(request.input.voter_public_key),
        "PBFT_VOTE_GENERATION_SIGNATURE_IDENTITY_MISMATCH"
    );
    let vote_hash = legacy_pbft_vote_signed_hash(
        request.input.block_hash,
        &request.vrf_sortition_rlp,
        &signature,
    );
    let vote_rlp = legacy_pbft_vote_rlp(
        request.input.block_hash,
        &request.vrf_sortition_rlp,
        &signature,
        Some(request.weight),
    );
    Ok(PbftGeneratedVote {
        status: PbftVoteGenerationStatus::Generated,
        error_code: "",
        accepted: true,
        vote_hash,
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
        has_weight: true,
        weight: request.weight,
        vote_rlp,
    })
}

fn generate_pbft_vote_inner(
    input: PbftVoteGenerationInput,
    weight_facts: Option<PbftVoteWeightFacts>,
) -> Result<PbftGeneratedVote> {
    if input.vote_type == PbftVoteType::Invalid
        || input.vote_type != PbftVoteType::from_step(input.step)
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
    let signed_rlp = legacy_pbft_vote_rlp(input.block_hash, &vrf_sortition_rlp, &signature, None);
    let mut vote = PbftGeneratedVote {
        status: PbftVoteGenerationStatus::Generated,
        error_code: "",
        accepted: true,
        vote_hash: keccak256(&signed_rlp),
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
        vote_rlp: signed_rlp,
    };
    let Some(facts) = weight_facts else {
        return Ok(vote);
    };
    if facts.voter_dpos_vote_count == 0 {
        return Ok(vote.reject_weight(
            PbftVoteGenerationStatus::ZeroStake,
            "PBFT_VOTE_GENERATION_ZERO_STAKE",
        ));
    }
    if facts.total_dpos_vote_count == 0 {
        return Ok(vote.reject_weight(
            PbftVoteGenerationStatus::ZeroTotalDpos,
            "PBFT_VOTE_GENERATION_ZERO_TOTAL_DPOS",
        ));
    }
    let weight = facts.vote_weight(input.vote_type, &vrf_output, &voter_public_key)?;
    if weight == 0 {
        return Ok(vote.reject_weight(
            PbftVoteGenerationStatus::ZeroWeight,
            "PBFT_VOTE_GENERATION_ZERO_WEIGHT",
        ));
    }
    vote.has_weight = true;
    vote.weight = weight;
    vote.vote_rlp = legacy_pbft_vote_rlp(
        input.block_hash,
        &vrf_sortition_rlp,
        &signature,
        Some(weight),
    );
    Ok(vote)
}

fn rejected(
    status: PbftVoteGenerationStatus,
    error_code: &'static str,
    input: PbftVoteGenerationInput,
) -> PbftGeneratedVote {
    PbftGeneratedVote {
        status,
        error_code,
        accepted: false,
        vote_hash: H256::zero(),
        signing_hash: H256::zero(),
        block_hash: input.block_hash,
        voter: H160::zero(),
        voter_public_key: [0; 64],
        vrf_public_key: [0; VRF_PUBLIC_KEY_BYTES],
        vrf_proof: [0; VRF_PROOF_BYTES],
        vrf_output: [0; VRF_OUTPUT_BYTES],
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

fn sign_hash(signing_key: &SigningKey, signing_hash: H256) -> Result<[u8; 65]> {
    let (signature, recovery_id) = signing_key
        .sign_prehash(signing_hash.as_bytes())
        .context("PBFT vote generation failed to sign vote hash")?;
    let signature_bytes = signature.to_bytes();
    let mut out = [0_u8; 65];
    out[..64].copy_from_slice(&signature_bytes);
    out[64] = recovery_id.to_byte();
    Ok(out)
}

fn public_key_from_signing_key(signing_key: &SigningKey) -> [u8; 64] {
    let encoded = signing_key.verifying_key().to_sec1_point(false);
    let mut out = [0_u8; 64];
    out.copy_from_slice(&encoded.as_bytes()[1..]);
    out
}

#[cfg(test)]
mod tests;
