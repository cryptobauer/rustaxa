//! Decode and verify legacy double-voting proofs.

use super::*;

/// Decoded legacy PBFT sortition fields required for double-vote slot checks.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct LegacyVrfPbftSortition {
    /// PBFT period carried inside the VRF sortition payload.
    pub period: u64,
    /// PBFT round carried inside the VRF sortition payload.
    pub round: u32,
    /// PBFT step carried inside the VRF sortition payload.
    pub step: u32,
    /// Legacy 80-byte VRF proof bytes preserved for vote-hash parity.
    pub proof: [u8; VRF_SORTITION_PROOF_SIZE],
}

/// PBFT vote metadata extracted from legacy calldata payload.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct LegacyPbftVoteMetadata {
    /// PBFT block hash that this vote targets.
    pub block_hash: H256,
    /// Legacy unsigned vote hash recovered from block hash and sortition RLP.
    pub vote_hash: H256,
    /// PBFT period extracted from the embedded sortition payload.
    pub period: u64,
    /// PBFT round extracted from the embedded sortition payload.
    pub round: u32,
    /// PBFT step extracted from the embedded sortition payload.
    pub step: u32,
    /// Reserved compatibility field; Go `NewVote` rejects vote lists carrying
    /// an extra weight item, so successful decodes always leave this unset.
    pub weight: Option<u64>,
}

/// Compact verified fact for legacy PBFT double-vote proof payload inspection.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct VerifiedLegacyDoubleVotingProof {
    /// Validator address recovered from both vote signatures.
    pub offender: H160,
    /// Canonical duplicate-detection key derived from sorted vote hashes.
    pub proof_key: H256,
    /// Vote hashes sorted by byte order so callers can persist stable proof facts.
    pub sorted_vote_hashes: [H256; 2],
    /// Metadata for the first ABI `bytes` vote payload.
    pub vote_a: LegacyPbftVoteMetadata,
    /// Metadata for the second ABI `bytes` vote payload.
    pub vote_b: LegacyPbftVoteMetadata,
}

/// Classification for a legacy slashing proof decode.
///
/// Outer ABI framing failures and semantic/signature rejection are ordinary
/// contract failures (status zero). Malformed nested vote/sortition RLP is a
/// hard input error: finalization must propagate it before publishing any
/// receipt, head, account, or DPoS state.
#[derive(Debug, Clone, Eq, PartialEq)]
pub enum LegacyDoubleVotingProofDecodeError {
    /// The selector, offsets, or dynamic-byte framing is malformed.
    OuterAbi(String),
    /// Nested PbftVote/VrfPbftSortition RLP is malformed or non-canonical.
    NestedRlp(String),
    /// The payload decodes but violates ordinary contract checks.
    Semantic(String),
}

macro_rules! semantic_ensure {
    ($condition:expr, $message:literal) => {
        if !$condition {
            return Err(LegacyDoubleVotingProofDecodeError::Semantic(
                $message.to_string(),
            ));
        }
    };
}

impl std::fmt::Display for LegacyDoubleVotingProofDecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OuterAbi(message) | Self::NestedRlp(message) | Self::Semantic(message) => {
                f.write_str(message)
            }
        }
    }
}

/// Verifies one legacy `commitDoubleVotingProof(bytes,bytes)` calldata payload.
///
/// It performs ABI decoding, legacy PbftVote parsing, signature recovery,
/// and the same slot/hash/sanity checks that the contract enforces.
pub fn verify_legacy_double_voting_proof_call_data(
    calldata: &[u8],
) -> std::result::Result<VerifiedLegacyDoubleVotingProof, LegacyDoubleVotingProofDecodeError> {
    let (vote_a_rlp, vote_b_rlp) = decode_commit_double_voting_call_data(calldata)
        .map_err(|err| LegacyDoubleVotingProofDecodeError::OuterAbi(err.to_string()))?;
    let vote_a = decode_legacy_pbft_vote(vote_a_rlp)
        .map_err(|err| LegacyDoubleVotingProofDecodeError::NestedRlp(err.to_string()))?;
    let vote_b = decode_legacy_pbft_vote(vote_b_rlp)
        .map_err(|err| LegacyDoubleVotingProofDecodeError::NestedRlp(err.to_string()))?;

    semantic_ensure!(
        vote_a.metadata.vote_hash != vote_b.metadata.vote_hash,
        "votes are identical"
    );
    semantic_ensure!(
        vote_a.metadata.period == vote_b.metadata.period,
        "invalid votes period/round/step"
    );
    semantic_ensure!(
        vote_a.metadata.round == vote_b.metadata.round,
        "invalid votes period/round/step"
    );
    semantic_ensure!(
        vote_a.metadata.step == vote_b.metadata.step,
        "invalid votes period/round/step"
    );

    semantic_ensure!(
        vote_a.metadata.block_hash != vote_b.metadata.block_hash,
        "invalid votes block hash"
    );

    if vote_a.metadata.step >= 5 && vote_a.metadata.step % 2 == 1 {
        let vote_a_zero = vote_a.metadata.block_hash.is_zero();
        let vote_b_zero = vote_b.metadata.block_hash.is_zero();
        semantic_ensure!(
            vote_a_zero == vote_b_zero,
            "invalid mixed zero/non-zero next-vote block hashes"
        );
    }

    let vote_a_offender = recover_validator_address(&vote_a.metadata.vote_hash, &vote_a.signature)
        .ok_or_else(|| {
            LegacyDoubleVotingProofDecodeError::Semantic("invalid vote signature".into())
        })?;
    let vote_b_offender = recover_validator_address(&vote_b.metadata.vote_hash, &vote_b.signature)
        .ok_or_else(|| {
            LegacyDoubleVotingProofDecodeError::Semantic("invalid vote signature".into())
        })?;

    semantic_ensure!(
        vote_a_offender == vote_b_offender,
        "invalid votes validator"
    );

    let sorted_vote_hashes = if vote_a.metadata.vote_hash < vote_b.metadata.vote_hash {
        [vote_a.metadata.vote_hash, vote_b.metadata.vote_hash]
    } else {
        [vote_b.metadata.vote_hash, vote_a.metadata.vote_hash]
    };

    Ok(VerifiedLegacyDoubleVotingProof {
        offender: vote_a_offender,
        proof_key: double_voting_proof_storage_key(sorted_vote_hashes[0], sorted_vote_hashes[1]),
        sorted_vote_hashes,
        vote_a: vote_a.metadata,
        vote_b: vote_b.metadata,
    })
}

/// Decodes the vote identities before the contract checks its live duplicate
/// marker. Signature and slot validation occur only after that marker read.
pub(crate) fn decoded_double_voting_proof_storage_key(
    calldata: &[u8],
) -> std::result::Result<H256, LegacyDoubleVotingProofDecodeError> {
    let (left, right) = decode_commit_double_voting_call_data(calldata)
        .map_err(|e| LegacyDoubleVotingProofDecodeError::OuterAbi(e.to_string()))?;
    let left = decode_legacy_pbft_vote(left)
        .map_err(|e| LegacyDoubleVotingProofDecodeError::NestedRlp(e.to_string()))?;
    let right = decode_legacy_pbft_vote(right)
        .map_err(|e| LegacyDoubleVotingProofDecodeError::NestedRlp(e.to_string()))?;
    semantic_ensure!(
        left.metadata.vote_hash != right.metadata.vote_hash,
        "votes are identical"
    );
    Ok(double_voting_proof_storage_key(
        left.metadata.vote_hash,
        right.metadata.vote_hash,
    ))
}

#[derive(Debug)]
struct DecodedLegacyPbftVote {
    metadata: LegacyPbftVoteMetadata,
    signature: [u8; SIGNATURE_SIZE],
}

fn decode_commit_double_voting_call_data(calldata: &[u8]) -> Result<(&[u8], &[u8])> {
    ensure!(
        calldata.len() >= 4,
        "commitDoubleVotingProof calldata is too short"
    );
    ensure!(
        calldata.starts_with(&function_selector(DOUBLE_VOTING_PROOF_FUNCTION)),
        "calldata selector does not match commitDoubleVotingProof(bytes,bytes)"
    );
    ensure!(
        calldata.len() >= 4 + 2 * WORD_SIZE,
        "commitDoubleVotingProof calldata must contain two argument offsets"
    );

    let offset_a = decode_call_data_offset(&calldata[4..36], "vote_a offset")?;
    let offset_b = decode_call_data_offset(&calldata[36..68], "vote_b offset")?;

    let vote_a = decode_call_data_bytes(calldata, offset_a, "vote_a")?;
    let vote_b = decode_call_data_bytes(calldata, offset_b, "vote_b")?;

    Ok((vote_a, vote_b))
}

fn decode_call_data_offset(word: &[u8], field: &str) -> Result<usize> {
    ensure!(word.len() == WORD_SIZE, "{field} must be one ABI word");
    ensure!(
        word[..24].iter().all(|byte| *byte == 0),
        "{field} exceeds supported address width"
    );
    let mut tail = [0u8; 8];
    tail.copy_from_slice(&word[24..WORD_SIZE]);
    Ok(u64::from_be_bytes(tail) as usize)
}

fn decode_call_data_bytes<'a>(calldata: &'a [u8], offset: usize, field: &str) -> Result<&'a [u8]> {
    let offset = offset
        .checked_add(4)
        .ok_or_else(|| anyhow!("{field} absolute offset overflow"))?;
    let header = offset
        .checked_add(WORD_SIZE)
        .ok_or_else(|| anyhow!("{field} offset overflow"))?;
    ensure!(header <= calldata.len(), "{field} offset out of bounds");

    let length = decode_call_data_offset(&calldata[offset..header], &format!("{field} length"))?;
    let end = header
        .checked_add(length)
        .ok_or_else(|| anyhow!("{field} payload length overflows"))?;
    ensure!(
        end <= calldata.len(),
        "{field} payload exceeds calldata bounds"
    );

    Ok(&calldata[header..end])
}

fn decode_legacy_pbft_vote(vote_rlp: &[u8]) -> Result<DecodedLegacyPbftVote> {
    let vote = Rlp::new(vote_rlp);
    ensure_single_rlp_value(&vote, vote_rlp, "legacy PbftVote")?;
    ensure_exact_list_items(&vote, 3, "legacy PbftVote")?;

    let block_hash: H256 = vote.val_at(0)?;
    let vrf_sortition = vote.val_at::<Vec<u8>>(1)?;
    let signature = vote.val_at::<Vec<u8>>(2)?;
    ensure!(
        signature.len() == SIGNATURE_SIZE,
        "legacy PbftVote signature must be exactly 65 bytes"
    );

    let mut signature_bytes = [0u8; SIGNATURE_SIZE];
    signature_bytes.copy_from_slice(&signature);

    let sortition = decode_legacy_vrf_sortition(&vrf_sortition)?;
    let vote_hash = legacy_pbft_vote_hash(block_hash, &vrf_sortition);
    Ok(DecodedLegacyPbftVote {
        metadata: LegacyPbftVoteMetadata {
            block_hash,
            vote_hash,
            period: sortition.period,
            round: sortition.round,
            step: sortition.step,
            weight: None,
        },
        signature: signature_bytes,
    })
}

fn decode_legacy_vrf_sortition(vrf_sortition: &[u8]) -> Result<LegacyVrfPbftSortition> {
    let vrf = Rlp::new(vrf_sortition);
    ensure_single_rlp_value(&vrf, vrf_sortition, "VrfPbftSortition")?;
    ensure_exact_list_items(&vrf, 4, "VrfPbftSortition")?;

    let period = vrf.val_at(0)?;
    let round = vrf.val_at(1)?;
    let step = vrf.val_at(2)?;
    let proof: Vec<u8> = vrf.val_at(3)?;
    ensure!(
        proof.len() == VRF_SORTITION_PROOF_SIZE,
        "VrfPbftSortition proof must be exactly 80 bytes"
    );
    let mut proof_bytes = [0u8; VRF_SORTITION_PROOF_SIZE];
    proof_bytes.copy_from_slice(&proof);

    Ok(LegacyVrfPbftSortition {
        period,
        round,
        step,
        proof: proof_bytes,
    })
}

fn ensure_single_rlp_value(rlp: &Rlp<'_>, encoded: &[u8], field: &str) -> Result<()> {
    let payload = rlp.payload_info()?;
    let encoded_len = payload
        .header_len
        .checked_add(payload.value_len)
        .ok_or_else(|| anyhow!("{field} RLP length overflows"))?;
    ensure!(
        encoded_len == encoded.len(),
        "{field} RLP has trailing bytes or incomplete payload"
    );
    Ok(())
}

/// Requires a list to contain exactly `expected` fully framed RLP values.
///
/// `Rlp::item_count` stops at the first malformed child. Summing the raw
/// framing of every expected child and comparing it with the declared list
/// payload also rejects an incomplete child prefix hidden after those values.
fn ensure_exact_list_items(rlp: &Rlp<'_>, expected: usize, field: &str) -> Result<()> {
    ensure!(rlp.is_list(), "{field} must be an RLP list");
    let payload = rlp.payload_info()?;
    let mut decoded_len = 0usize;
    for index in 0..expected {
        let child = rlp.at(index)?;
        decoded_len = decoded_len
            .checked_add(child.as_raw().len())
            .ok_or_else(|| anyhow!("{field} child length overflows"))?;
    }
    ensure!(
        decoded_len == payload.value_len,
        "{field} must contain exactly {expected} complete items"
    );
    Ok(())
}

pub(super) fn recover_validator_address(
    hash: &H256,
    signature: &[u8; SIGNATURE_SIZE],
) -> Option<H160> {
    use k256::ecdsa::{RecoveryId, Signature, VerifyingKey};

    let encoded_recovery = signature[64];
    if encoded_recovery >= 8 {
        return None;
    }
    let mut recovery_id = RecoveryId::try_from(encoded_recovery & !4).ok()?;
    let mut signature = Signature::try_from(&signature[..SIGNATURE_SIZE - 1]).ok()?;
    if let Some(normalized) = signature.normalize_s() {
        signature = normalized;
        recovery_id = RecoveryId::new(!recovery_id.is_y_odd(), recovery_id.is_x_reduced());
    }
    let public_key =
        VerifyingKey::recover_from_prehash(hash.as_bytes(), &signature, recovery_id).ok()?;
    let uncompressed = public_key.to_encoded_point(false);
    let public_key_hash = keccak256(&uncompressed.as_bytes()[1..]);
    Some(H160::from_slice(&public_key_hash.as_bytes()[12..]))
}

pub(super) fn legacy_pbft_vote_hash(block_hash: H256, vrf_sortition_rlp: &[u8]) -> H256 {
    let mut stream = RlpStream::new_list(2);
    stream.append(&block_hash);
    stream.append(&vrf_sortition_rlp);
    keccak256(&stream.out())
}
