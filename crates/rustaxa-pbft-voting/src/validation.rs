//! Inspect canonical vote bytes and verify signatures and sortition with supplied stake and VRF facts.
//! The result identifies rejection and tells the caller when to record a replay marker.

use anyhow::{Result, anyhow, bail, ensure};
use ethereum_types::{H160, H256};
use rlp::{Rlp, RlpStream};
use rustaxa_types::keccak256;
use rustaxa_vdf::vrf::{
    self, VRF_OUTPUT_BYTES, VRF_PROOF_BYTES, VRF_PUBLIC_KEY_BYTES, VRF_SECRET_KEY_BYTES,
};

use super::PbftVoteType;

mod binomial;
mod canonical;
mod sortition;
mod wire;

pub use canonical::{
    InspectedPbftVote, InspectedPbftVoteInput, StrictVrfVerification, StrictVrfVerificationCache,
    validate_canonical_pbft_vote,
};
pub(crate) use sortition::calculate_pbft_vote_weight;
pub use sortition::{
    PbftProposerSortitionRequest, PbftProposerSortitionResult, PbftProposerSortitionStatus,
    PbftProposerSortitionValidatedRequest, PbftPublicProposerSortitionInput,
    PbftPublicProposerVrfRequest, complete_public_proposer_sortition,
    generate_and_validate_proposer_sortition,
    generate_and_validate_proposer_sortition_with_prepared_request, pbft_vote_sortition_threshold,
    prepare_and_validate_pbft_proposer_sortition_request, prepare_public_proposer_vrf,
};
pub(crate) use wire::{
    InspectedSignedVoteFields, decode_vote_for_bundle, inspect_signed_vote_fields,
    legacy_pbft_vote_rlp, legacy_pbft_vote_signed_hash, legacy_vrf_message_rlp,
};
pub use wire::{inspect_canonical_pbft_vote, legacy_pbft_vote_signing_hash};
#[cfg(feature = "packet_pipeline_bench")]
pub use wire::{start_vote_recovery_count, take_vote_recovery_count};

const SIGNATURE_BYTES: usize = 65;
const RECOVERED_PUBLIC_KEY_BYTES: usize = 64;

/// Peer-data status for canonical PBFT vote byte inspection.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftCanonicalVoteInspectionStatus {
    /// The vote decoded and its signature recovered a voter identity.
    Valid,
    /// The vote RLP or nested VRF-sortition RLP is malformed.
    MalformedRlp,
    /// The vote RLP decoded, but signature recovery failed.
    InvalidSignature,
}

impl PbftCanonicalVoteInspectionStatus {
    /// Stable numeric status used by CXX bridge payloads and tests.
    #[must_use]
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Valid => 0,
            Self::MalformedRlp => 1,
            Self::InvalidSignature => 2,
        }
    }
}

/// Canonical PBFT vote inspection decoded from legacy `PbftVote::rlp(true, false)` bytes.
///
/// The inspection owns no live vote object and performs no FinalChain or
/// KeyManager lookups. It preserves both hashes needed by the legacy vote
/// contract: `signing_hash` is the unsigned hash signed by the voter, while
/// `vote_hash` is the signed hash used as the vote identifier.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftCanonicalVoteInspection {
    /// Decode/signature inspection status.
    pub status: PbftCanonicalVoteInspectionStatus,
    /// Stable error code for bridge/log consumers.
    pub error_code: &'static str,
    /// Hash of canonical signed PBFT vote bytes.
    pub vote_hash: H256,
    /// Hash of unsigned `[block_hash, vrf_sortition_rlp]` bytes used for signing.
    pub signing_hash: H256,
    /// Voted PBFT block hash.
    pub block_hash: H256,
    /// PBFT period embedded in the VRF-sortition message.
    pub period: u64,
    /// PBFT round embedded in the VRF-sortition message.
    pub round: u64,
    /// PBFT step embedded in the VRF-sortition message.
    pub step: u64,
    /// Vote type derived from `step`.
    pub vote_type: PbftVoteType,
    /// Recovered 64-byte uncompressed secp256k1 public key without the `0x04` prefix.
    pub recovered_public_key: [u8; RECOVERED_PUBLIC_KEY_BYTES],
    /// Recovered voter address derived from the public key.
    pub recovered_voter: H160,
    /// Whether signature recovery succeeded.
    pub signature_valid: bool,
    /// VRF proof embedded in the sortition payload.
    pub vrf_proof: [u8; VRF_PROOF_BYTES],
    /// Whether a legacy persisted vote supplied an embedded weight.
    pub has_embedded_weight: bool,
    /// Embedded weight when present; ignored by validation.
    pub embedded_weight: u64,
}

/// External state facts needed to validate an inspected canonical PBFT vote.
///
/// Infrastructure supplies these facts after reading FinalChain and resolving
/// the validator VRF key. Rust uses them together with the canonical vote bytes
/// to verify VRF proof output, compute the sortition threshold, and calculate
/// the authoritative validation weight. They remain an internal/native planner
/// boundary and are not exposed through the composed CXX admission API.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PbftVoteValidationExternalFacts {
    /// Whether voter DPoS lookup completed without a future-state error.
    pub voter_dpos_ready: bool,
    /// Eligible DPoS vote count for the recovered voter.
    pub voter_dpos_vote_count: u64,
    /// Whether total DPoS lookup completed without a future-state error.
    pub total_dpos_ready: bool,
    /// Total eligible DPoS vote count.
    pub total_dpos_vote_count: u64,
    /// True when FinalChain reported state behind the vote period.
    pub future_dpos_state: bool,
    /// True when a non-future lookup or bridge invariant failed.
    pub unknown_error: bool,
    /// Whether KeyManager lookup completed.
    pub vrf_key_ready: bool,
    /// Whether KeyManager returned a VRF public key.
    pub has_vrf_key: bool,
    /// VRF public key bytes returned for the recovered voter.
    pub vrf_public_key: [u8; VRF_PUBLIC_KEY_BYTES],
    /// Whether strict VRF verification is required.
    pub strict_vrf: bool,
    /// PBFT committee size used for soft/cert/next vote sortition.
    pub committee_size: u64,
    /// Proposal committee size used for proposal vote sortition.
    pub number_of_proposers: u64,
    /// Whether the caller supplied an already verified sidecar weight.
    pub has_preverified_weight: bool,
    /// Already verified sidecar weight for trusted `addVerifiedVote` callers.
    pub preverified_weight: u64,
}

/// Caller-owned policy and trusted-weight inputs for one PBFT vote admission.
///
/// This request deliberately excludes FinalChain and VRF lookup results. The
/// infrastructure adapter resolves those facts after canonical inspection,
/// while a trusted preverified weight permits validation enrichment to skip
/// its voter-stake, VRF-key, and total-stake reads. With zero preverified weight, a vote with a valid type
/// stays pending and the caller can retry it.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PbftVoteAdmissionValidationRequest {
    /// Whether strict VRF verification is required for an unweighted vote.
    pub strict_vrf: bool,
    /// PBFT committee size used for soft/cert/next vote sortition.
    pub committee_size: u64,
    /// Proposal committee size used for proposal vote sortition.
    pub number_of_proposers: u64,
    /// Whether the caller supplied an already verified sidecar weight.
    pub has_preverified_weight: bool,
    /// Already verified sidecar weight for trusted admission callers.
    pub preverified_weight: u64,
}

/// Complete Rust validation result for one canonical PBFT vote.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftCanonicalVoteValidation {
    /// Existing validation status, extended with inspection failures.
    pub status: PbftVoteValidationStatus,
    /// Stable error code for bridge/log consumers.
    pub error_code: &'static str,
    /// Whether validation accepted the vote.
    pub accepted: bool,
    /// Whether validation rejected the vote.
    pub rejected: bool,
    /// Whether the replay marker should be inserted for this vote hash.
    pub mark_validated_replay: bool,
    /// Hash of canonical signed PBFT vote bytes.
    pub vote_hash: H256,
    /// Hash of unsigned bytes used for signature recovery.
    pub signing_hash: H256,
    /// Voted PBFT block hash.
    pub block_hash: H256,
    /// PBFT period.
    pub period: u64,
    /// PBFT round.
    pub round: u64,
    /// PBFT step.
    pub step: u64,
    /// Vote type derived from step.
    pub vote_type: PbftVoteType,
    /// Recovered voter address.
    pub recovered_voter: H160,
    /// Recovered 64-byte public key.
    pub recovered_public_key: [u8; RECOVERED_PUBLIC_KEY_BYTES],
    /// Whether signature recovery succeeded.
    pub signature_valid: bool,
    /// True when the VRF supplied an output or the caller supplied a trusted weight.
    pub vrf_valid: bool,
    /// Whether a sortition threshold was calculated.
    pub has_sortition_threshold: bool,
    /// Sortition threshold used for weight calculation.
    pub sortition_threshold: u64,
    /// True when validation calculated a weight or used a trusted weight.
    pub weight_calculated: bool,
    /// Calculated or trusted PBFT vote weight.
    pub calculated_weight: u64,
    /// VRF output when available. The trusted-weight path returns zero bytes.
    pub vrf_output: [u8; VRF_OUTPUT_BYTES],
}

/// Deterministic status for one received PBFT vote validation plan.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftVoteValidationStatus {
    /// More caller facts are required before the vote can be accepted or rejected.
    Pending,
    /// All supplied facts are valid and the vote is accepted.
    Valid,
    /// FinalChain reported zero eligible stake for the voter.
    ZeroStake,
    /// KeyManager has no VRF public key for the voter at the vote period.
    MissingVrfKey,
    /// Vote signature verification failed.
    InvalidSignature,
    /// VRF proof verification failed.
    InvalidVrfProof,
    /// Weight calculation completed but returned zero.
    ZeroWeight,
    /// FinalChain state is behind the vote period and the vote must not be cached.
    FutureDposState,
    /// The caller reported an unexpected validation failure.
    UnknownError,
    /// The vote type is not a valid PBFT validation target.
    InvalidVoteType,
}

impl PbftVoteValidationStatus {
    /// Stable numeric status used by CXX bridge payloads and tests.
    #[must_use]
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Pending => 0,
            Self::Valid => 1,
            Self::ZeroStake => 2,
            Self::MissingVrfKey => 3,
            Self::InvalidSignature => 4,
            Self::InvalidVrfProof => 5,
            Self::ZeroWeight => 6,
            Self::FutureDposState => 7,
            Self::UnknownError => 8,
            Self::InvalidVoteType => 9,
        }
    }
}

/// Caller-supplied fact bundle for one received PBFT vote validation pass.
///
/// Each `*_ready` flag distinguishes facts not collected yet from collected
/// facts whose value is false or zero. The planner tests voter stake, the VRF key, the signature, the VRF proof, and
/// the weight in that order.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PbftVoteValidationFact {
    /// Legacy PBFT vote type.
    pub vote_type: PbftVoteType,
    /// Whether FinalChain voter-count lookup completed.
    pub dpos_vote_count_ready: bool,
    /// DPoS eligible vote count for the voter when ready.
    pub dpos_vote_count: u64,
    /// Whether VRF key lookup completed.
    pub vrf_key_ready: bool,
    /// Whether a VRF key exists for the voter.
    pub has_vrf_key: bool,
    /// Whether signature verification completed.
    pub signature_ready: bool,
    /// Result of signature verification.
    pub signature_valid: bool,
    /// Whether VRF proof verification completed.
    pub vrf_sortition_ready: bool,
    /// Result of VRF proof verification.
    pub vrf_sortition_valid: bool,
    /// Whether total DPoS vote-count lookup completed.
    pub total_dpos_vote_count_ready: bool,
    /// Total DPoS eligible vote count when ready.
    pub total_dpos_vote_count: u64,
    /// Whether vote-weight calculation completed.
    pub weight_ready: bool,
    /// Calculated vote weight when ready.
    pub weight: u64,
    /// True when FinalChain state is behind the requested vote period.
    pub future_dpos_state: bool,
    /// True when the caller caught an unexpected validation failure.
    pub unknown_error: bool,
    /// PBFT committee size used for soft/cert/next vote sortition.
    pub committee_size: u64,
    /// Proposer committee size used for proposal vote sortition.
    pub number_of_proposers: u64,
}

/// Deterministic validation plan for one received PBFT vote.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PbftVoteValidationPlan {
    /// Primary validation status.
    pub status: PbftVoteValidationStatus,
    /// Whether validation is complete and accepted.
    pub accepted: bool,
    /// Whether validation is complete and rejected.
    pub rejected: bool,
    /// Whether the caller must write the replay marker for this vote hash.
    pub mark_validated_replay: bool,
    /// Whether a sortition threshold has been computed.
    pub has_sortition_threshold: bool,
    /// Sortition threshold to use for weight calculation when present.
    pub sortition_threshold: u64,
}

impl PbftVoteValidationPlan {
    fn pending(mark_validated_replay: bool, threshold: Option<u64>) -> Self {
        Self {
            status: PbftVoteValidationStatus::Pending,
            accepted: false,
            rejected: false,
            mark_validated_replay,
            has_sortition_threshold: threshold.is_some(),
            sortition_threshold: threshold.unwrap_or_default(),
        }
    }

    fn rejected(status: PbftVoteValidationStatus, mark_validated_replay: bool) -> Self {
        Self {
            status,
            accepted: false,
            rejected: true,
            mark_validated_replay,
            has_sortition_threshold: false,
            sortition_threshold: 0,
        }
    }

    fn accepted(threshold: Option<u64>) -> Self {
        Self {
            status: PbftVoteValidationStatus::Valid,
            accepted: true,
            rejected: false,
            mark_validated_replay: true,
            has_sortition_threshold: threshold.is_some(),
            sortition_threshold: threshold.unwrap_or_default(),
        }
    }
}

/// Plans validation for one received PBFT vote from explicit caller facts.
///
/// An invalid vote type, future state, or lookup error takes precedence over the
/// stake check. The caller can record a replay marker after voter stake is ready
/// and these checks pass, including when a later check is pending or rejects the vote.
#[must_use]
pub fn plan_pbft_vote_validation(fact: PbftVoteValidationFact) -> PbftVoteValidationPlan {
    if matches!(fact.vote_type, PbftVoteType::Invalid) {
        return PbftVoteValidationPlan::rejected(PbftVoteValidationStatus::InvalidVoteType, false);
    }
    if fact.future_dpos_state {
        return PbftVoteValidationPlan::rejected(PbftVoteValidationStatus::FutureDposState, false);
    }
    if fact.unknown_error {
        return PbftVoteValidationPlan::rejected(PbftVoteValidationStatus::UnknownError, false);
    }
    if !fact.dpos_vote_count_ready {
        return PbftVoteValidationPlan::pending(false, None);
    }

    let threshold = if fact.total_dpos_vote_count_ready {
        pbft_vote_sortition_threshold(
            fact.total_dpos_vote_count,
            fact.vote_type,
            fact.committee_size,
            fact.number_of_proposers,
        )
        .ok()
    } else {
        None
    };

    if fact.dpos_vote_count == 0 {
        return PbftVoteValidationPlan::rejected(PbftVoteValidationStatus::ZeroStake, true);
    }
    if !fact.vrf_key_ready {
        return PbftVoteValidationPlan::pending(true, threshold);
    }
    if !fact.has_vrf_key {
        return PbftVoteValidationPlan::rejected(PbftVoteValidationStatus::MissingVrfKey, true);
    }
    if !fact.signature_ready {
        return PbftVoteValidationPlan::pending(true, threshold);
    }
    if !fact.signature_valid {
        return PbftVoteValidationPlan::rejected(PbftVoteValidationStatus::InvalidSignature, true);
    }
    if !fact.vrf_sortition_ready {
        return PbftVoteValidationPlan::pending(true, threshold);
    }
    if !fact.vrf_sortition_valid {
        return PbftVoteValidationPlan::rejected(PbftVoteValidationStatus::InvalidVrfProof, true);
    }
    if !fact.total_dpos_vote_count_ready || !fact.weight_ready {
        return PbftVoteValidationPlan::pending(true, threshold);
    }
    if fact.weight == 0 {
        return PbftVoteValidationPlan::rejected(PbftVoteValidationStatus::ZeroWeight, true);
    }

    PbftVoteValidationPlan::accepted(threshold)
}

#[cfg(test)]
mod tests;
