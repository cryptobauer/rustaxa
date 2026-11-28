//! Inspects canonical vote RLP and recovers signer identity.

use super::*;

/// Inspects canonical legacy PBFT vote bytes without external state access.
///
/// Malformed peer-controlled payloads and invalid signatures are returned as
/// inspection statuses rather than errors. The only `Err` cases are internal
/// invariants that would indicate a code bug in the inspection implementation.
pub fn inspect_canonical_pbft_vote(vote_rlp: &[u8]) -> Result<PbftCanonicalVoteInspection> {
    match decode_canonical_pbft_vote(vote_rlp) {
        Ok(decoded) => Ok(decoded),
        Err(_) => Ok(PbftCanonicalVoteInspection {
            status: PbftCanonicalVoteInspectionStatus::MalformedRlp,
            error_code: "PBFT_CANONICAL_VOTE_MALFORMED_RLP",
            vote_hash: H256::zero(),
            signing_hash: H256::zero(),
            block_hash: H256::zero(),
            period: 0,
            round: 0,
            step: 0,
            vote_type: PbftVoteType::Invalid,
            recovered_public_key: [0; RECOVERED_PUBLIC_KEY_BYTES],
            recovered_voter: H160::zero(),
            signature_valid: false,
            vrf_proof: [0; VRF_PROOF_BYTES],
            has_embedded_weight: false,
            embedded_weight: 0,
        }),
    }
}

fn decode_canonical_pbft_vote(vote_rlp: &[u8]) -> Result<PbftCanonicalVoteInspection> {
    let vote = Rlp::new(vote_rlp);
    let item_count = vote.item_count()?;
    ensure!(
        item_count == 3 || item_count == 4,
        "PBFT vote RLP must contain block_hash, vrf_sortition, signature and optional weight"
    );

    let block_hash: H256 = vote.val_at(0)?;
    let vrf_sortition_rlp = vote.val_at::<Vec<u8>>(1)?;
    let signature = vote.val_at::<Vec<u8>>(2)?;
    ensure!(
        signature.len() == SIGNATURE_BYTES,
        "PBFT vote signature must be exactly {SIGNATURE_BYTES} bytes"
    );
    let signature: [u8; SIGNATURE_BYTES] = signature
        .try_into()
        .map_err(|_| anyhow!("PBFT vote signature length checked above"))?;

    let sortition = decode_legacy_vrf_sortition(&vrf_sortition_rlp)?;
    let signing_hash = legacy_pbft_vote_signing_hash(block_hash, &vrf_sortition_rlp);
    let vote_hash = legacy_pbft_vote_signed_hash(block_hash, &vrf_sortition_rlp, &signature);
    let embedded_weight = if item_count == 4 {
        Some(vote.val_at(3)?)
    } else {
        None
    };

    let Some((recovered_public_key, recovered_voter)) =
        recover_vote_public_key_and_address(&signing_hash, &signature)
    else {
        return Ok(PbftCanonicalVoteInspection {
            status: PbftCanonicalVoteInspectionStatus::InvalidSignature,
            error_code: "PBFT_CANONICAL_VOTE_INVALID_SIGNATURE",
            vote_hash,
            signing_hash,
            block_hash,
            period: sortition.period,
            round: sortition.round,
            step: sortition.step,
            vote_type: sortition.vote_type,
            recovered_public_key: [0; RECOVERED_PUBLIC_KEY_BYTES],
            recovered_voter: H160::zero(),
            signature_valid: false,
            vrf_proof: sortition.proof,
            has_embedded_weight: embedded_weight.is_some(),
            embedded_weight: embedded_weight.unwrap_or_default(),
        });
    };

    Ok(PbftCanonicalVoteInspection {
        status: PbftCanonicalVoteInspectionStatus::Valid,
        error_code: "",
        vote_hash,
        signing_hash,
        block_hash,
        period: sortition.period,
        round: sortition.round,
        step: sortition.step,
        vote_type: sortition.vote_type,
        recovered_public_key,
        recovered_voter,
        signature_valid: true,
        vrf_proof: sortition.proof,
        has_embedded_weight: embedded_weight.is_some(),
        embedded_weight: embedded_weight.unwrap_or_default(),
    })
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
struct LegacyVrfSortition {
    period: u64,
    round: u64,
    step: u64,
    vote_type: PbftVoteType,
    proof: [u8; VRF_PROOF_BYTES],
}

fn decode_legacy_vrf_sortition(vrf_sortition_rlp: &[u8]) -> Result<LegacyVrfSortition> {
    let sortition = Rlp::new(vrf_sortition_rlp);
    ensure!(
        sortition.item_count()? == 4,
        "PBFT VRF sortition RLP must contain period, round, step and proof"
    );

    let period = sortition.val_at(0)?;
    let round = sortition.val_at(1)?;
    let step = sortition.val_at(2)?;
    let proof = sortition.val_at::<Vec<u8>>(3)?;
    ensure!(
        proof.len() == VRF_PROOF_BYTES,
        "PBFT VRF proof must be exactly {VRF_PROOF_BYTES} bytes"
    );

    Ok(LegacyVrfSortition {
        period,
        round,
        step,
        vote_type: pbft_vote_type_from_step(step),
        proof: proof
            .try_into()
            .map_err(|_| anyhow!("PBFT VRF proof length checked above"))?,
    })
}

/// Computes the legacy PBFT vote pre-signature hash.
///
/// Inputs are the voted block hash and encoded `VrfPbftSortition` payload.
/// The output must match C++ `PbftVote::sha3(false)` and is shared by Rust
/// validation and generation so both paths use one canonical byte contract.
pub(crate) fn legacy_pbft_vote_signing_hash(block_hash: H256, vrf_sortition_rlp: &[u8]) -> H256 {
    let mut stream = RlpStream::new_list(2);
    stream.append(&block_hash);
    stream.append(&vrf_sortition_rlp);
    keccak256(&stream.out())
}

/// Computes the legacy signed PBFT vote identifier.
///
/// The output must match C++ `PbftVote::sha3(true)` for an unweighted canonical
/// vote. Embedded storage weight is not part of the vote identifier.
pub(crate) fn legacy_pbft_vote_signed_hash(
    block_hash: H256,
    vrf_sortition_rlp: &[u8],
    signature: &[u8; SIGNATURE_BYTES],
) -> H256 {
    let mut stream = RlpStream::new_list(3);
    stream.append(&block_hash);
    stream.append(&vrf_sortition_rlp);
    stream.append(&signature.as_slice());
    keccak256(&stream.out())
}

/// Encodes the legacy PBFT VRF message `[period, round, step]`.
///
/// This is the exact message signed by Taraxa VRF for PBFT vote sortition.
pub(crate) fn legacy_vrf_message_rlp(period: u64, round: u64, step: u64) -> Vec<u8> {
    let mut stream = RlpStream::new_list(3);
    stream.append(&period);
    stream.append(&round);
    stream.append(&step);
    stream.out().to_vec()
}

fn recover_vote_public_key_and_address(
    signing_hash: &H256,
    signature: &[u8; SIGNATURE_BYTES],
) -> Option<([u8; RECOVERED_PUBLIC_KEY_BYTES], H160)> {
    use k256::ecdsa::{RecoveryId, Signature, VerifyingKey};

    let recovery_id = RecoveryId::try_from(signature[64]).ok()?;
    let signature = Signature::try_from(&signature[..SIGNATURE_BYTES - 1]).ok()?;
    let recovered_key =
        VerifyingKey::recover_from_prehash(signing_hash.as_bytes(), &signature, recovery_id)
            .ok()?;
    let uncompressed = recovered_key.to_encoded_point(false);
    let public_key_bytes = &uncompressed.as_bytes()[1..];
    let mut recovered_public_key = [0_u8; RECOVERED_PUBLIC_KEY_BYTES];
    recovered_public_key.copy_from_slice(public_key_bytes);
    let public_key_hash = keccak256(public_key_bytes);
    let recovered_voter = H160::from_slice(&public_key_hash.as_bytes()[12..]);
    Some((recovered_public_key, recovered_voter))
}

const fn pbft_vote_type_from_step(step: u64) -> PbftVoteType {
    match step {
        0 => PbftVoteType::Invalid,
        1 => PbftVoteType::Propose,
        2 => PbftVoteType::Soft,
        3 => PbftVoteType::Cert,
        _ => PbftVoteType::Next,
    }
}
