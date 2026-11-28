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

pub use rustaxa_vdf::vdf_sortition::VdfSortitionPayload as DagVdfSortitionPayload;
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

    let votes = normalized_vdf_vote_count(
        input.sender_eligible_vote_count,
        input.vdf_sortition_max_vote_count,
    )?;
    let params = input.sortition_params;
    ensure!(
        params.vdf.difficulty_max >= params.vdf.difficulty_min,
        "VDF difficulty max must be greater than or equal to min"
    );
    ensure!(
        params.vrf.threshold_upper > params.vdf.difficulty_max - params.vdf.difficulty_min,
        "VDF threshold upper must cover the difficulty range"
    );
    let result = vdf_sortition::verify_with_normalized_votes(
        &payload,
        &input.vdf_input,
        vdf_sortition::VdfSortitionVerifyConfig {
            threshold_upper: params.vrf.threshold_upper,
            difficulty_min: params.vdf.difficulty_min,
            difficulty_max: params.vdf.difficulty_max,
            difficulty_stale: params.vdf.difficulty_stale,
            lambda_bound: params.vdf.lambda_bound,
        },
        &input.vrf_output,
        votes,
        vdf_sortition::legacy_vdf_modulus_ascii_hex(),
    )?;
    Ok(DagVdfSortitionVerification {
        vdf_status: if result.vdf_status == vdf_sortition::DAG_VERIFY_VDF_STATUS_VALID {
            DAG_VERIFY_VDF_STATUS_VALID
        } else {
            DAG_VERIFY_VDF_STATUS_INVALID
        },
        difficulty: result.difficulty,
        expected_difficulty: result.expected_difficulty,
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
