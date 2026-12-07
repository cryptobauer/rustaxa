//! Inspects canonical vote RLP and recovers signer identity.

use super::*;

#[cfg(feature = "packet_pipeline_bench")]
thread_local! {
    static VOTE_RECOVERY_COUNT: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Starts counting recovery calls on the calling thread.
#[cfg(feature = "packet_pipeline_bench")]
pub fn start_vote_recovery_count() {
    VOTE_RECOVERY_COUNT.set(Some(0));
}

/// Returns the recovery count and disables counting on the calling thread.
#[cfg(feature = "packet_pipeline_bench")]
pub fn take_vote_recovery_count() -> u64 {
    VOTE_RECOVERY_COUNT.take().unwrap_or_default()
}

/// Inspects a legacy PBFT vote and recovers its signer without external state.
/// Malformed data and invalid signatures return distinct inspection statuses.
pub fn inspect_canonical_pbft_vote(vote_rlp: &[u8]) -> Result<PbftCanonicalVoteInspection> {
    Ok(match inspect_signed_vote_fields(vote_rlp) {
        Ok(fields) => fields.inspection,
        Err(_) => malformed_inspection(),
    })
}

pub(super) fn malformed_inspection() -> PbftCanonicalVoteInspection {
    PbftCanonicalVoteInspection {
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
    }
}

/// Carries the original signed fields alongside their inspection for payload encoders.
pub(crate) struct InspectedSignedVoteFields<'a> {
    pub(crate) inspection: PbftCanonicalVoteInspection,
    pub(crate) vrf_sortition_rlp: &'a [u8],
    pub(crate) signature: &'a [u8; SIGNATURE_BYTES],
}

/// Returns a payload error for an invalid outer field. Invalid nested sortition
/// or weight produces a malformed inspection, as required by the payload builders.
pub(crate) fn inspect_signed_vote_fields(vote_rlp: &[u8]) -> Result<InspectedSignedVoteFields<'_>> {
    let fields = decode_vote_for_bundle(vote_rlp)?;
    let inspection = if fields.well_formed {
        fields.inspect_signature()
    } else {
        malformed_inspection()
    };
    Ok(InspectedSignedVoteFields {
        inspection,
        vrf_sortition_rlp: fields.vrf_sortition_rlp,
        signature: fields.signature,
    })
}

/// Decoded payload fields used by bundle encoders. The signed hash excludes weight.
/// These fields contain no claim about signature validity.
pub(crate) struct BundleVoteFields<'a> {
    pub(crate) vote_hash: H256,
    pub(crate) block_hash: H256,
    pub(crate) period: u64,
    pub(crate) round: u64,
    pub(crate) step: u64,
    pub(crate) vrf_proof: [u8; VRF_PROOF_BYTES],
    pub(crate) embedded_weight: Option<u64>,
    pub(crate) signature: &'a [u8; SIGNATURE_BYTES],
    vrf_sortition_rlp: &'a [u8],
    well_formed: bool,
}

/// Decodes signed fields and computes the bundle key without recovering a signer.
/// Invalid outer fields return payload errors. Legacy bundle checks see zero
/// metadata and an absent weight for invalid nested sortition or weight.
pub(crate) fn decode_vote_for_bundle(vote_rlp: &[u8]) -> Result<BundleVoteFields<'_>> {
    let vote = Rlp::new(vote_rlp);
    let item_count = vote.item_count()?;
    ensure!(
        item_count == 3 || item_count == 4,
        "PBFT vote payload must contain block_hash, vrf_sortition, signature and optional weight"
    );
    let block_hash = vote.val_at(0)?;
    let vrf_sortition_rlp = byte_string(&vote.at(1)?)?;
    let signature = byte_string(&vote.at(2)?)?.try_into().map_err(|_| {
        anyhow!("PBFT vote payload signature must be exactly {SIGNATURE_BYTES} bytes")
    })?;
    let sortition = decode_legacy_vrf_sortition(vrf_sortition_rlp);
    let weight = (item_count == 4).then(|| vote.val_at(3)).transpose();
    let mut fields = BundleVoteFields {
        vote_hash: H256::zero(),
        block_hash: H256::zero(),
        period: 0,
        round: 0,
        step: 0,
        vrf_proof: [0; VRF_PROOF_BYTES],
        embedded_weight: None,
        signature,
        vrf_sortition_rlp,
        well_formed: false,
    };
    if let (Ok(sortition), Ok(weight)) = (sortition, weight) {
        fields.vote_hash = legacy_pbft_vote_signed_hash(block_hash, vrf_sortition_rlp, signature);
        fields.block_hash = block_hash;
        fields.period = sortition.period;
        fields.round = sortition.round;
        fields.step = sortition.step;
        fields.vrf_proof = sortition.proof;
        fields.embedded_weight = weight;
        fields.well_formed = true;
    }
    Ok(fields)
}

fn byte_string<'a>(item: &Rlp<'a>) -> Result<&'a [u8], rlp::DecoderError> {
    // data() also accepts lists and redundant single-byte headers. Apply the
    // same scalar checks as Vec<u8>::decode before borrowing the payload.
    item.decoder().decode_value(|_| Ok(()))?;
    item.data()
}

impl BundleVoteFields<'_> {
    fn inspect_signature(&self) -> PbftCanonicalVoteInspection {
        let signing_hash = legacy_pbft_vote_signing_hash(self.block_hash, self.vrf_sortition_rlp);
        #[cfg(feature = "packet_pipeline_bench")]
        VOTE_RECOVERY_COUNT.with(|count| {
            if let Some(calls) = count.get() {
                count.set(Some(calls + 1));
            }
        });
        let recovered = rustaxa_types::recover_public_key(self.signature, &signing_hash);
        let (status, error_code, recovered_public_key, recovered_voter) = match recovered {
            Some(key) => (
                PbftCanonicalVoteInspectionStatus::Valid,
                "",
                key,
                rustaxa_types::address_from_public_key(&key),
            ),
            None => (
                PbftCanonicalVoteInspectionStatus::InvalidSignature,
                "PBFT_CANONICAL_VOTE_INVALID_SIGNATURE",
                [0; RECOVERED_PUBLIC_KEY_BYTES],
                H160::zero(),
            ),
        };
        PbftCanonicalVoteInspection {
            status,
            error_code,
            vote_hash: self.vote_hash,
            signing_hash,
            block_hash: self.block_hash,
            period: self.period,
            round: self.round,
            step: self.step,
            vote_type: PbftVoteType::from_step(self.step),
            recovered_public_key,
            recovered_voter,
            signature_valid: recovered.is_some(),
            vrf_proof: self.vrf_proof,
            has_embedded_weight: self.embedded_weight.is_some(),
            embedded_weight: self.embedded_weight.unwrap_or_default(),
        }
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
struct LegacyVrfSortition {
    period: u64,
    round: u64,
    step: u64,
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
    let proof = byte_string(&sortition.at(3)?)?
        .try_into()
        .map_err(|_| anyhow!("PBFT VRF proof must be exactly {VRF_PROOF_BYTES} bytes"))?;

    Ok(LegacyVrfSortition {
        period,
        round,
        step,
        proof,
    })
}

/// Computes the legacy PBFT vote pre-signature hash.
///
/// Inputs are the voted block hash and encoded `VrfPbftSortition` payload.
/// The output must match C++ `PbftVote::sha3(false)` and is shared by Rust
/// validation and generation so both paths use one canonical byte contract.
pub fn legacy_pbft_vote_signing_hash(block_hash: H256, vrf_sortition_rlp: &[u8]) -> H256 {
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
    keccak256(&signed_vote_stream(block_hash, vrf_sortition_rlp, signature, None).out())
}

/// Encodes the signed vote for transport, or with its weight for persistence.
/// The sortition bytes are embedded unchanged in an RLP byte string.
pub(crate) fn legacy_pbft_vote_rlp(
    block_hash: H256,
    vrf_sortition_rlp: &[u8],
    signature: &[u8; SIGNATURE_BYTES],
    weight: Option<u64>,
) -> Vec<u8> {
    signed_vote_stream(block_hash, vrf_sortition_rlp, signature, weight)
        .out()
        .to_vec()
}

fn signed_vote_stream(
    block_hash: H256,
    vrf_sortition_rlp: &[u8],
    signature: &[u8; SIGNATURE_BYTES],
    weight: Option<u64>,
) -> RlpStream {
    let mut stream = RlpStream::new_list(if weight.is_some() { 4 } else { 3 });
    stream.append(&block_hash);
    stream.append(&vrf_sortition_rlp);
    stream.append(&signature.as_slice());
    if let Some(weight) = weight {
        stream.append(&weight);
    }
    stream
}

/// Encodes the legacy PBFT VRF message `[period, round, step]`.
///
/// This is the exact message signed by VRF for PBFT vote sortition.
pub(crate) fn legacy_vrf_message_rlp(period: u64, round: u64, step: u64) -> Vec<u8> {
    let mut stream = RlpStream::new_list(3);
    stream.append(&period);
    stream.append(&round);
    stream.append(&step);
    stream.out().to_vec()
}
