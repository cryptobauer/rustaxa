//! Encodes PBFT vote payloads for persistence, slashing, and network egress.
//! Storage includes the caller-supplied weight. The signed vote hash excludes it.

use anyhow::{Result, ensure};
use ethereum_types::H256;
use rlp::{Rlp, RlpStream};

use super::validation::{
    InspectedPbftVoteInput, InspectedSignedVoteFields, decode_vote_for_bundle,
    inspect_signed_vote_fields, legacy_pbft_vote_rlp,
};

/// Rust-built PBFT vote payload for a downstream executor.
///
/// `hash` is the canonical signed vote hash used as the legacy storage key and
/// verified-vote identity. `vote_rlp` is either the unweighted canonical signed
/// vote payload for slashing or the weighted storage payload when constructed
/// by [`build_weighted_pbft_vote_payload`].
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftVotePayloadRecord {
    /// Canonical signed PBFT vote hash.
    pub hash: H256,
    /// Legacy PBFT vote RLP bytes for the requested executor.
    pub vote_rlp: Vec<u8>,
}

/// Legacy-compatible optimized PBFT vote bundle for network egress.
///
/// `bundle_rlp` matches C++ `encodePbftVotesBundleRlp`: common
/// block/period/round/step metadata plus raw per-vote optimized entries where
/// each entry is `[vrf_proof, signature]`. It is the inner votes-bundle payload
/// and is not a tarcap packet wrapper.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftOptimizedVoteBundlePayload {
    /// Shared voted PBFT block hash.
    pub block_hash: H256,
    /// Shared PBFT period.
    pub period: u64,
    /// Shared PBFT round.
    pub round: u64,
    /// Shared PBFT vote step.
    pub step: u64,
    /// Vote hashes included in the same order as the optimized RLP entries.
    pub vote_hashes: Vec<H256>,
    /// Optimized legacy PBFT votes-bundle RLP bytes.
    pub bundle_rlp: Vec<u8>,
}

/// Builds the weighted PBFT vote storage payload from canonical signed bytes.
///
/// Inputs:
/// - `canonical_vote_rlp`: legacy `PbftVote::rlp(true, false)` bytes. Inputs
///   that already contain a weight are accepted but re-encoded with `weight`.
/// - `weight`: authoritative Rust-calculated non-zero vote weight.
///
/// Outputs:
/// - `PbftVotePayloadRecord` whose `vote_rlp` matches
///   `PbftVote::rlp(true, true)` for persistence.
///
/// Invariants and edge behavior:
/// - The vote hash is derived from the canonical signed vote and never includes
///   the embedded storage weight.
/// - Malformed RLP, invalid signatures, or zero weight are rejected as errors
///   because this function is used after admission validation has succeeded.
pub fn build_weighted_pbft_vote_payload(
    canonical_vote_rlp: &[u8],
    weight: u64,
) -> Result<PbftVotePayloadRecord> {
    let fields = inspect_vote_for_storage(canonical_vote_rlp, weight)?;
    Ok(payload_record(&fields, Some(weight)))
}

/// Builds weighted storage bytes and unweighted slashing bytes for the same admitted vote.
///
/// Both records use the signed vote hash. A supplied weight replaces any embedded
/// weight. A zero supplied weight, malformed vote, or invalid signature returns an error.
pub fn build_pbft_vote_admission_payloads(
    canonical_vote_rlp: &[u8],
    weight: u64,
) -> Result<(PbftVotePayloadRecord, PbftVotePayloadRecord)> {
    let fields = inspect_vote_for_storage(canonical_vote_rlp, weight)?;
    Ok(admission_payloads(&fields, weight))
}

impl InspectedPbftVoteInput<'_> {
    /// Encodes weighted storage and unweighted slashing payloads from this input.
    pub fn build_admission_payloads(
        &self,
        weight: u64,
    ) -> Result<(PbftVotePayloadRecord, PbftVotePayloadRecord)> {
        ensure!(
            weight > 0,
            "PBFT weighted vote payload requires non-zero weight"
        );
        let fields = self
            .signed_fields()
            .filter(|fields| fields.inspection.signature_valid)
            .ok_or_else(|| {
                anyhow::anyhow!("PBFT weighted vote payload requires a valid signature")
            })?;
        Ok(admission_payloads(fields, weight))
    }
}

fn admission_payloads(
    fields: &InspectedSignedVoteFields<'_>,
    weight: u64,
) -> (PbftVotePayloadRecord, PbftVotePayloadRecord) {
    (
        payload_record(fields, Some(weight)),
        payload_record(fields, None),
    )
}

fn inspect_vote_for_storage(vote_rlp: &[u8], weight: u64) -> Result<InspectedSignedVoteFields<'_>> {
    ensure!(
        weight > 0,
        "PBFT weighted vote payload requires non-zero weight"
    );
    let fields = inspect_signed_vote_fields(vote_rlp)?;
    ensure!(
        fields.inspection.signature_valid,
        "PBFT weighted vote payload requires a valid signature"
    );
    Ok(fields)
}

fn payload_record(
    fields: &InspectedSignedVoteFields<'_>,
    weight: Option<u64>,
) -> PbftVotePayloadRecord {
    PbftVotePayloadRecord {
        hash: fields.inspection.vote_hash,
        vote_rlp: legacy_pbft_vote_rlp(
            fields.inspection.block_hash,
            fields.vrf_sortition_rlp,
            fields.signature,
            weight,
        ),
    }
}

/// Builds the unweighted PBFT vote payload used by slashing calldata.
///
/// Inputs:
/// - `canonical_vote_rlp`: legacy signed PBFT vote bytes. Inputs with embedded
///   weight are accepted and normalized back to the unweighted signed payload.
///
/// Outputs:
/// - `PbftVotePayloadRecord` whose `vote_rlp` matches
///   `PbftVote::rlp(true, false)` and whose hash is the signed vote hash.
///
/// Edge behavior:
/// - Malformed RLP or invalid signatures are rejected because slashing proof
///   planning requires canonical, signed votes.
pub fn build_slashing_pbft_vote_payload(
    canonical_vote_rlp: &[u8],
) -> Result<PbftVotePayloadRecord> {
    let fields = inspect_signed_vote_fields(canonical_vote_rlp)?;
    ensure!(
        fields.inspection.signature_valid,
        "PBFT slashing payload requires a valid signature"
    );
    Ok(payload_record(&fields, None))
}

/// Builds a legacy latest-round `2t+1` vote bundle from weighted vote records.
///
/// Inputs:
/// - `records`: weighted PBFT vote payload records in the exact order selected
///   by the verified-vote executor.
///
/// Outputs:
/// - RLP list where each item is appended as a raw weighted PBFT vote payload,
///   matching the C++ `RLPStream(votes.size()).appendRaw(vote->rlp(true,true))`
///   storage shape.
///
/// Edge behavior:
/// - Empty bundles are rejected because legacy persistence expects at least one
///   vote and derives metadata from the first record.
/// - Each record must decode as a four-field weighted PBFT vote payload.
///   The caller supplies records with signatures verified during admission or restore.
pub fn build_weighted_pbft_vote_bundle(records: &[PbftVotePayloadRecord]) -> Result<Vec<u8>> {
    ensure!(
        !records.is_empty(),
        "PBFT 2t+1 vote bundle requires at least one vote"
    );

    let mut stream = RlpStream::new_list(records.len());
    for record in records {
        ensure_weighted_vote_payload(record)?;
        stream.append_raw(&record.vote_rlp, 1);
    }
    Ok(stream.out().to_vec())
}

/// Builds a legacy optimized PBFT votes-bundle for network egress.
///
/// Inputs:
/// - `records`: canonical signed or storage-weighted PBFT vote payload records
///   in the exact order the caller wants to send.
/// - `block_hash`, `period`, `round`, and `step`: explicit 2t+1 mapping
///   metadata selected by the verified-vote index.
///
/// Outputs:
/// - Inner `OptimizedPbftVotesBundle` RLP bytes compatible with legacy network
///   decoding. The tarcap packet wrapper remains a network-layer concern.
///
/// Invariants and edge behavior:
/// - Empty bundles are rejected because legacy optimized bundle decoding
///   expects shared metadata derived from at least one vote.
/// - The caller supplies records with previously verified signatures.
/// - Every record must be a canonical signed payload whose canonical hash
///   matches the record key. An embedded storage weight is accepted but not
///   required because network ingress retains unweighted canonical bytes.
/// - Every decoded payload must match the requested block/period/round/step so
///   callers cannot accidentally build a mixed-header network bundle.
pub fn build_optimized_pbft_vote_bundle(
    records: &[PbftVotePayloadRecord],
    block_hash: H256,
    period: u64,
    round: u64,
    step: u64,
) -> Result<PbftOptimizedVoteBundlePayload> {
    ensure!(
        !records.is_empty(),
        "PBFT optimized vote bundle requires at least one vote"
    );

    let mut vote_hashes = Vec::with_capacity(records.len());
    let mut stream = RlpStream::new_list(5);
    stream.append(&block_hash);
    stream.append(&period);
    stream.append(&round);
    stream.append(&step);
    stream.begin_list(records.len());
    for record in records {
        let fields = decode_vote_for_bundle(&record.vote_rlp)?;
        ensure!(
            fields.vote_hash == record.hash,
            "PBFT optimized vote payload hash mismatches record key"
        );
        ensure!(
            fields.block_hash == block_hash
                && fields.period == period
                && fields.round == round
                && fields.step == step,
            "PBFT optimized vote bundle payload mismatches requested metadata"
        );

        stream.begin_list(2);
        stream.append(&fields.vrf_proof.as_slice());
        stream.append(&fields.signature.as_slice());
        vote_hashes.push(record.hash);
    }

    Ok(PbftOptimizedVoteBundlePayload {
        block_hash,
        period,
        round,
        step,
        vote_hashes,
        bundle_rlp: stream.out().to_vec(),
    })
}

fn ensure_weighted_vote_payload(record: &PbftVotePayloadRecord) -> Result<()> {
    let vote = Rlp::new(&record.vote_rlp);
    ensure!(
        vote.item_count()? == 4,
        "PBFT storage vote payload must include weight"
    );
    // A malformed stored vote has the zero inspection hash and no weight.
    let (hash, weight) = decode_vote_for_bundle(&record.vote_rlp)
        .map(|vote| (vote.vote_hash, vote.embedded_weight))
        .unwrap_or_default();
    ensure!(
        hash == record.hash,
        "PBFT storage vote payload hash mismatches record key"
    );
    ensure!(
        weight.unwrap_or_default() > 0,
        "PBFT storage vote payload requires non-zero embedded weight"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PbftVoteType;
    use crate::generation::{
        PbftVoteGenerationInput, PbftVoteGenerationStatus, generate_pbft_vote,
    };
    use crate::test_keys::{NODE_SECRET, VRF_SECRET};
    use crate::validation::inspect_canonical_pbft_vote;
    use k256::ecdsa::signature::hazmat::PrehashSigner;
    use rustaxa_vdf::vrf;

    fn vote_rlp(block_hash: [u8; 32]) -> Vec<u8> {
        vote_rlp_with(block_hash, 12, 2, 3)
    }

    fn vote_rlp_with(block_hash: [u8; 32], period: u64, round: u64, step: u64) -> Vec<u8> {
        let generated = generate_pbft_vote(PbftVoteGenerationInput {
            block_hash: block_hash.into(),
            vote_type: PbftVoteType::Cert,
            period,
            round,
            step,
            node_secret: NODE_SECRET,
            vrf_secret: VRF_SECRET,
            expected_voter: "17c5185167401ed00cf5f5b2fc97d9bbfdb7d025".parse().unwrap(),
            expected_vrf_public_key: vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
        })
        .unwrap();
        assert_eq!(generated.status, PbftVoteGenerationStatus::Generated);
        generated.vote_rlp
    }

    #[test]
    fn weighted_payload_preserves_vote_hash_and_embeds_weight() {
        let canonical = vote_rlp([7; 32]);
        let canonical_hash = inspect_canonical_pbft_vote(&canonical).unwrap().vote_hash;

        let record = build_weighted_pbft_vote_payload(&canonical, 42).unwrap();
        let weighted = inspect_canonical_pbft_vote(&record.vote_rlp).unwrap();

        assert_eq!(record.hash, canonical_hash);
        assert_eq!(weighted.vote_hash, canonical_hash);
        assert!(weighted.has_embedded_weight);
        assert_eq!(weighted.embedded_weight, 42);
    }

    #[test]
    fn slashing_payload_normalizes_away_embedded_weight() {
        let canonical = vote_rlp([8; 32]);
        let weighted = build_weighted_pbft_vote_payload(&canonical, 11).unwrap();

        let slashing = build_slashing_pbft_vote_payload(&weighted.vote_rlp).unwrap();
        let inspected = inspect_canonical_pbft_vote(&slashing.vote_rlp).unwrap();

        assert_eq!(slashing.hash, weighted.hash);
        assert!(!inspected.has_embedded_weight);
    }

    #[test]
    fn admission_payloads_replace_embedded_weight_and_preserve_the_signed_bytes() {
        let canonical = vote_rlp([9; 32]);
        let old = build_weighted_pbft_vote_payload(&canonical, 11).unwrap();
        let expected = build_weighted_pbft_vote_payload(&canonical, 42).unwrap();
        for input in [&canonical, &old.vote_rlp] {
            let inspected = InspectedPbftVoteInput::from_rlp(input);
            assert_eq!(inspected.vote_rlp(), input.as_slice());
            let (storage, slashing) = inspected.build_admission_payloads(42).unwrap();
            assert_eq!(
                (storage.clone(), slashing.clone()),
                build_pbft_vote_admission_payloads(input, 42).unwrap()
            );
            assert_eq!(storage, expected);
            assert_eq!(slashing.hash, expected.hash);
            assert_eq!(slashing.vote_rlp, canonical);
        }
    }

    #[test]
    fn weighted_bundle_uses_raw_vote_items_in_order() {
        let first = build_weighted_pbft_vote_payload(&vote_rlp([1; 32]), 10).unwrap();
        let second = build_weighted_pbft_vote_payload(&vote_rlp([2; 32]), 20).unwrap();

        let bundle = build_weighted_pbft_vote_bundle(&[first.clone(), second.clone()]).unwrap();
        let decoded = Rlp::new(&bundle);

        assert_eq!(decoded.item_count().unwrap(), 2);
        assert_eq!(decoded.at(0).unwrap().as_raw(), first.vote_rlp.as_slice());
        assert_eq!(decoded.at(1).unwrap().as_raw(), second.vote_rlp.as_slice());
    }

    #[test]
    fn optimized_bundle_uses_shared_header_and_compact_vote_items() {
        let canonical = vote_rlp([3; 32]);
        let first = build_weighted_pbft_vote_payload(&canonical, 10).unwrap();
        let fields = inspect_signed_vote_fields(&canonical).unwrap();
        let second_key = k256::ecdsa::SigningKey::from_slice(&[0x24; 32]).unwrap();
        let (signature, recovery) = second_key
            .sign_prehash(fields.inspection.signing_hash.as_bytes())
            .unwrap();
        let mut second_signature = [0_u8; 65];
        second_signature[..64].copy_from_slice(&signature.to_bytes());
        second_signature[64] = recovery.to_byte();
        let second_rlp = legacy_pbft_vote_rlp(
            [3; 32].into(),
            fields.vrf_sortition_rlp,
            &second_signature,
            None,
        );
        let second = build_weighted_pbft_vote_payload(&second_rlp, 20).unwrap();

        let bundle = build_optimized_pbft_vote_bundle(
            &[first.clone(), second.clone()],
            [3; 32].into(),
            12,
            2,
            3,
        )
        .unwrap();
        let decoded = Rlp::new(&bundle.bundle_rlp);

        assert_eq!(bundle.vote_hashes, vec![first.hash, second.hash]);
        assert_eq!(decoded.item_count().unwrap(), 5);
        assert_eq!(decoded.val_at::<H256>(0).unwrap(), [3; 32].into());
        assert_eq!(decoded.val_at::<u64>(1).unwrap(), 12);
        assert_eq!(decoded.val_at::<u64>(2).unwrap(), 2);
        assert_eq!(decoded.val_at::<u64>(3).unwrap(), 3);
        let entries = decoded.at(4).unwrap();
        assert_eq!(entries.item_count().unwrap(), 2);
        for (entry, signature) in entries.iter().zip([fields.signature, &second_signature]) {
            assert_eq!(entry.item_count().unwrap(), 2);
            assert_eq!(
                entry.at(0).unwrap().data().unwrap(),
                fields.inspection.vrf_proof
            );
            assert_eq!(entry.at(1).unwrap().data().unwrap(), signature);
        }
    }

    #[test]
    fn optimized_bundle_rejects_empty_records() {
        let err = build_optimized_pbft_vote_bundle(&[], [3; 32].into(), 12, 2, 3)
            .unwrap_err()
            .to_string();
        assert!(err.contains("requires at least one vote"));
    }

    #[test]
    fn optimized_bundle_rejects_mixed_metadata() {
        let first = build_weighted_pbft_vote_payload(&vote_rlp([3; 32]), 10).unwrap();
        let second =
            build_weighted_pbft_vote_payload(&vote_rlp_with([3; 32], 12, 4, 3), 20).unwrap();

        let err = build_optimized_pbft_vote_bundle(&[first, second], [3; 32].into(), 12, 2, 3)
            .unwrap_err()
            .to_string();
        assert!(err.contains("mismatches requested metadata"));
    }
}
