//! Decodes the canonical VDF payload and verifies embedded VRF, difficulty and proof.

use super::*;

/// Consensus-specific DAG VDF sortition verification input.
///
/// Inputs:
/// - `block_rlp`: canonical eight-field DAG block RLP, including transactions
///   and the embedded VDF sortition payload.
/// - `vdf_input`: canonical VDF message bytes used by the block proposer.
/// - `sortition_params`: runtime sortition parameters for the proposal period.
/// - `vrf_output`: legacy/compatibility precomputed VRF output. This field is
///   still required for legacy callers that have not migrated to embedded VRF
///   proof verification.
/// - `vrf_public_key` + `vrf_input`: optional Rust-owned embedded VRF contract.
///   When both are present, Rust verifies `vrf_proof` from the payload with
///   these inputs instead of trusting precomputed `vrf_output`.
/// - `sender_eligible_vote_count`: sender vote count used to normalize VRF
///   threshold selection.
/// - `vdf_sortition_max_vote_count`: period-effective max vote count used for
///   the vote normalization denominator.
///
/// Edge behavior:
/// malformed RLP and impossible runtime parameters are operational errors;
/// invalid difficulty or VDF proof are consensus-invalid facts returned as
/// `DAG_VERIFY_VDF_STATUS_INVALID`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagVdfSortitionInput {
    pub block_rlp: Vec<u8>,
    pub vdf_input: Vec<u8>,
    pub sortition_params: crate::sortition::SortitionParams,
    pub vrf_output: [u8; 64],
    pub vrf_public_key: Vec<u8>,
    pub vrf_input: Vec<u8>,
    pub sender_eligible_vote_count: u64,
    pub vdf_sortition_max_vote_count: u64,
}

/// Result of Rust-owned DAG VDF sortition verification.
///
/// Output invariants:
/// - `vdf_status` is `VALID` only when the embedded difficulty and Wesolowski
///   proof match the supplied sortition parameters and verified VRF output.
/// - `difficulty` is the embedded block difficulty decoded from the VDF RLP.
/// - `expected_difficulty` is the difficulty derived from the supplied VRF
///   output and vote counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagVdfSortitionVerification {
    pub vdf_status: u8,
    pub difficulty: u16,
    pub expected_difficulty: u16,
}

/// Decoded VDF sortition payload embedded in a DAG block.
///
/// The canonical C++ payload is `[vrf_proof, vdf_solution_proof,
/// vdf_solution_output, difficulty]`. The VRF proof is exposed separately for
/// the application-owned key/VRF leaf, while the Wesolowski solution and
/// difficulty are consumed by Rust-owned DAG VDF verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagVdfSortitionPayload {
    pub vrf_proof: [u8; 80],
    pub vdf_solution_proof: Vec<u8>,
    pub vdf_solution_output: Vec<u8>,
    pub difficulty: u16,
}

/// Inputs for constructing and verifying DAG VDF data directly from block RLP.
///
/// `DagManager` verifies VDF sortition by:
/// - building a legacy VRF message from `(block_level, proposal_period_hash)`
/// - building a VDF message from `(pivot, tx_hashes)`
/// - validating both signatures/proofs against the embedded payload in `block_rlp`.
///
/// This keeps CXX payloads flat and explicit while preserving the legacy
/// message format in Rust, where canonical RLP bytes are recomputed from the
/// block data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagVdfSortitionBlockInput {
    pub block_rlp: Vec<u8>,
    pub block_level: u64,
    pub proposal_period_hash: H256,
    pub vrf_public_key: [u8; 32],
    pub sortition_params: crate::sortition::SortitionParams,
    pub sender_eligible_vote_count: u64,
    pub vdf_sortition_max_vote_count: u64,
}

/// Extracts the VRF proof embedded in canonical DAG block RLP.
///
/// This helper remains available for legacy compatibility paths that still need
/// to extract the embedded VRF proof from the payload. Malformed block or VDF
/// RLP is returned as an operational bridge error because callers cannot verify
/// the peer-supplied payload without decoding it.
pub fn extract_dag_vdf_vrf_proof(block_rlp: &[u8]) -> Result<[u8; 80]> {
    Ok(decode_dag_vdf_sortition_payload(block_rlp)?.vrf_proof)
}

/// Verifies the DAG block VDF proof and sortition difficulty in Rust.
///
/// The preferred input is an embedded VRF proof input tuple:
/// `vrf_public_key` + `vrf_input`. When both fields are supplied, Rust verifies
/// the embedded proof directly from the DAG block payload.
/// Legacy callers can still provide `vrf_output` for compatibility while the
/// migration to embedded verification completes.
pub fn verify_dag_vdf_sortition(
    input: DagVdfSortitionInput,
) -> Result<DagVdfSortitionVerification> {
    let block = DagBlock::try_from(DagBlockRlp::new(&input.block_rlp))
        .context("decode canonical DAG block RLP for VDF verification")?;
    let payload = decode_vdf_sortition_payload(&block.vdf)
        .context("decode DAG block VDF sortition payload")?;

    let verify_embedded_vrf = !(input.vrf_public_key.is_empty() && input.vrf_input.is_empty());
    ensure!(
        !(verify_embedded_vrf && (input.vrf_public_key.is_empty() || input.vrf_input.is_empty())),
        "embedded VRF verification requires both vrf_public_key and vrf_input"
    );

    if verify_embedded_vrf {
        ensure!(
            input.vrf_public_key.len() == 32,
            "embedded VRF public key must be 32 bytes"
        );
        let mut public_key = [0_u8; 32];
        public_key.copy_from_slice(&input.vrf_public_key);
        let result = sortition::verify_legacy_vdf_sortition(
            LegacySortitionParams {
                vrf_threshold_upper: input.sortition_params.vrf.threshold_upper,
                vdf_difficulty_min: input.sortition_params.vdf.difficulty_min,
                vdf_difficulty_max: input.sortition_params.vdf.difficulty_max,
                vdf_difficulty_stale: input.sortition_params.vdf.difficulty_stale,
                vdf_lambda_bound: input.sortition_params.vdf.lambda_bound,
            },
            &public_key,
            &block.vdf,
            &input.vrf_input,
            &input.vdf_input,
            input.sender_eligible_vote_count,
            input.vdf_sortition_max_vote_count,
        )?;

        let vdf_status = if result.status == sortition::LEGACY_SORTITION_STATUS_VALID {
            DAG_VERIFY_VDF_STATUS_VALID
        } else {
            DAG_VERIFY_VDF_STATUS_INVALID
        };

        return Ok(DagVdfSortitionVerification {
            vdf_status,
            difficulty: result.actual_difficulty,
            expected_difficulty: result.expected_difficulty,
        });
    }

    let normalized_vote_count = normalized_vdf_vote_count(
        input.sender_eligible_vote_count,
        input.vdf_sortition_max_vote_count,
    )?;
    let threshold = threshold_from_vrf_output(&input.vrf_output, normalized_vote_count);
    let expected_difficulty =
        calculate_vdf_sortition_difficulty(input.sortition_params, threshold)?;

    if payload.difficulty != expected_difficulty {
        return Ok(DagVdfSortitionVerification {
            vdf_status: DAG_VERIFY_VDF_STATUS_INVALID,
            difficulty: payload.difficulty,
            expected_difficulty,
        });
    }

    let solution = VdfSolution {
        first: payload.vdf_solution_proof,
        second: payload.vdf_solution_output,
    };
    let vdf = WesolowskiVdf::new(
        u32::from(input.sortition_params.vdf.lambda_bound),
        u32::from(payload.difficulty),
        input.vdf_input,
        LEGACY_VDF_MODULUS_ASCII_HEX.to_vec(),
    );
    let verifier = WesolowskiVerifier::new(&vdf);
    let vdf_status = if verifier.verify(&solution) {
        DAG_VERIFY_VDF_STATUS_VALID
    } else {
        DAG_VERIFY_VDF_STATUS_INVALID
    };

    Ok(DagVdfSortitionVerification {
        vdf_status,
        difficulty: payload.difficulty,
        expected_difficulty,
    })
}

/// Builds the legacy VRF input message for DAG sortition.
///
/// The C++ `VrfSortitionBase::makeVrfInput` uses a default `dev::RLPStream`
/// and appends `block_level` followed by `proposal_period_hash`. This is a
/// sequence of two RLP items, not an RLP list.
pub fn construct_dag_vrf_input(block_level: u64, proposal_period_hash: H256) -> Vec<u8> {
    let mut stream = rlp::RlpStream::new();
    stream.append(&block_level);
    stream.append(&proposal_period_hash);
    stream.out().to_vec()
}

/// Builds the legacy VDF message from DAG block pivot and transaction hashes.
///
/// The C++ `DagManager::getVdfMessage` uses a default `dev::RLPStream` and
/// appends the pivot followed by each transaction hash. This is a sequence of
/// RLP items, not an RLP list.
pub fn construct_dag_vdf_message(pivot: H256, transaction_hashes: &[H256]) -> Vec<u8> {
    let mut stream = rlp::RlpStream::new();
    stream.append(&pivot);
    for tx_hash in transaction_hashes {
        stream.append(tx_hash);
    }
    stream.out().to_vec()
}

/// Verifies DAG VDF sortition from canonical block payload and high-level sortition
/// parameters.
///
/// Rust re-builds both:
/// - VRF message from `block_level` + `proposal_period_hash`
/// - VDF message from `pivot` + `transactions` of `block_rlp`
///
/// This path requires explicit `vrf_public_key` and thus always uses embedded
/// VRF verification. Legacy precomputed-output compatibility should route through
/// `verify_dag_vdf_sortition` directly.
pub fn verify_dag_vdf_sortition_from_block(
    input: DagVdfSortitionBlockInput,
) -> Result<DagVdfSortitionVerification> {
    let block = DagBlock::try_from(DagBlockRlp::new(&input.block_rlp))
        .context("decode canonical DAG block RLP for VDF verification")?;
    ensure!(
        block.level == input.block_level,
        "block level mismatch: input={} block={}",
        input.block_level,
        block.level
    );

    let vrf_input = construct_dag_vrf_input(input.block_level, input.proposal_period_hash);
    let vdf_input = construct_dag_vdf_message(block.pivot, &block.transactions);

    verify_dag_vdf_sortition(DagVdfSortitionInput {
        block_rlp: input.block_rlp,
        vdf_input,
        sortition_params: input.sortition_params,
        vrf_output: [0_u8; 64],
        vrf_public_key: input.vrf_public_key.to_vec(),
        vrf_input,
        sender_eligible_vote_count: input.sender_eligible_vote_count,
        vdf_sortition_max_vote_count: input.vdf_sortition_max_vote_count,
    })
}

fn decode_dag_vdf_sortition_payload(block_rlp: &[u8]) -> Result<DagVdfSortitionPayload> {
    let block = DagBlock::try_from(DagBlockRlp::new(block_rlp))
        .context("decode canonical DAG block RLP for VDF payload")?;
    decode_vdf_sortition_payload(&block.vdf)
}

pub(super) fn decode_vdf_sortition_payload(vdf_rlp: &[u8]) -> Result<DagVdfSortitionPayload> {
    const VDF_SORTITION_FIELD_COUNT: usize = 4;
    const VRF_PROOF_BYTES: usize = 80;

    let rlp = Rlp::new(vdf_rlp);
    ensure!(
        rlp.item_count()? == VDF_SORTITION_FIELD_COUNT,
        "invalid DAG VDF sortition field count"
    );

    let proof_bytes = rlp.at(0)?.data()?;
    ensure!(
        proof_bytes.len() == VRF_PROOF_BYTES,
        "invalid DAG VDF VRF proof length"
    );
    let mut vrf_proof = [0_u8; VRF_PROOF_BYTES];
    vrf_proof.copy_from_slice(proof_bytes);

    Ok(DagVdfSortitionPayload {
        vrf_proof,
        vdf_solution_proof: rlp.val_at(1)?,
        vdf_solution_output: rlp.val_at(2)?,
        difficulty: rlp.val_at(3)?,
    })
}

fn normalized_vdf_vote_count(vote_count: u64, total_vote_count: u64) -> Result<u16> {
    const VOTES_PROPORTION: u64 = 1000;

    ensure!(
        total_vote_count != 0,
        "VDF sortition max vote count cannot be zero"
    );
    let normalized = vote_count
        .checked_mul(VOTES_PROPORTION)
        .context("VDF sortition vote normalization overflow")?
        / total_vote_count;
    ensure!(
        normalized <= u64::from(u16::MAX),
        "VDF sortition normalized vote count exceeds u16"
    );
    Ok(normalized as u16)
}

fn threshold_from_vrf_output(vrf_output: &[u8; 64], vote_count: u16) -> u16 {
    const MINSTD_RAND_MULTIPLIER: u16 = 48271;

    let mut threshold = (u16::from(vrf_output[1]) << 8) | u16::from(vrf_output[0]);
    if vote_count > 1 {
        let mut min_threshold = threshold;
        let mut threshold_candidate = threshold;
        for _ in 1..vote_count {
            threshold_candidate = threshold_candidate.wrapping_mul(MINSTD_RAND_MULTIPLIER);
            if threshold_candidate < min_threshold {
                min_threshold = threshold_candidate;
            }
        }
        threshold = min_threshold;
    }
    threshold
}

fn calculate_vdf_sortition_difficulty(
    params: crate::sortition::SortitionParams,
    threshold: u16,
) -> Result<u16> {
    const THRESHOLD_CORRECTION: u32 = 10;

    ensure!(
        params.vdf.difficulty_max >= params.vdf.difficulty_min,
        "VDF difficulty max must be greater than or equal to min"
    );
    let number_of_difficulties =
        u32::from(params.vdf.difficulty_max - params.vdf.difficulty_min) + 1;
    ensure!(
        number_of_difficulties != 0,
        "VDF difficulty range cannot be empty"
    );
    ensure!(
        u32::from(params.vrf.threshold_upper) >= number_of_difficulties,
        "VDF threshold upper must cover the difficulty range"
    );

    let corrected_threshold = u32::from(threshold) * THRESHOLD_CORRECTION;
    if corrected_threshold >= u32::from(params.vrf.threshold_upper) {
        Ok(params.vdf.difficulty_stale)
    } else {
        let bucket_width = u32::from(params.vrf.threshold_upper) / number_of_difficulties;
        ensure!(
            bucket_width != 0,
            "VDF difficulty bucket width cannot be zero"
        );
        Ok(params.vdf.difficulty_min + (corrected_threshold / bucket_width) as u16)
    }
}

/// Legacy VDF modulus bytes used by C++ `VdfSortition`.
///
/// C++ defines the modulus as `dev::asBytes("<hex text>")`, which preserves
/// the ASCII hex characters instead of decoding them into binary. Production
/// parity therefore requires using these exact 256 bytes until the VDF/VRF
/// module contract is deliberately migrated.
pub(super) const LEGACY_VDF_MODULUS_ASCII_HEX: &[u8] =
    b"3d1055a514e17cce1290ccb5befb256b00b8aac664e39e754466fcd631004c9e23d16f23\
      9aee2a207e5173a7ee8f90ee9ab9b6a745d27c6e850e7ca7332388dfef7e5bbe6267d1f7\
      9f9330e44715b3f2066f903081836c1c83ca29126f8fdc5f5922bf3f9ddb4540171691ac\
      cc1ef6a34b2a804a18159c89c39b16edee2ede35";
