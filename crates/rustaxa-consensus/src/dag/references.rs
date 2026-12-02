//! Derives frontier metadata and validates block references, prechecks, and transaction availability.

use super::*;

/// Deterministic DAG frontier derived from a ghost path and DAG leaves.
///
/// Inputs:
/// - `pivot`: last hash in the ghost path (or zero hash when the path is empty).
/// - `tips`: leaf hashes excluding `pivot`.
///
/// Output invariants:
/// - `tips` never contains `pivot`.
/// - tip order is preserved from the input `leaves`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagFrontier {
    pub pivot: H256,
    pub tips: Vec<H256>,
}

/// Rust-owned DAG proposer graph facts for one proposal attempt.
///
/// Inputs:
/// - `frontier`: cached pivot and tips derived from the current Rust DAG graph.
/// - `propose_level`: next DAG level computed from Rust block-level metadata.
/// - `anchor`: current finalized DAG anchor used for non-finalized pressure gating.
/// - `non_finalized_block_count`: total live non-finalized DAG blocks.
/// - `non_finalized_min_difficulty`: minimum VDF difficulty among live non-finalized blocks, or `u32::MAX` when empty.
///
/// Invariants:
/// - `propose_level` is one greater than the highest available frontier reference level.
/// - Missing frontier metadata contributes level `0`, preserving legacy proposer behavior while keeping the lookup in
///   Rust-owned DAG state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagProposerFrontierFacts {
    pub frontier: DagFrontier,
    pub propose_level: u64,
    pub anchor: H256,
    pub non_finalized_block_count: usize,
    pub non_finalized_min_difficulty: u32,
}

/// Per-reference metadata used for pivot/tip level validation.
///
/// Inputs:
/// - `hash`: pivot/tip hash being validated.
/// - `found`: whether the reference block metadata exists.
/// - `level`: reference block level when `found == true`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagReferenceMetadata {
    pub hash: H256,
    pub found: bool,
    pub level: u64,
}

/// Result of validating block level against pivot/tip metadata availability.
///
/// Output fields:
/// - `ok`: true only when there are no missing references and level matches.
/// - `expected_level`: max(parent-level + 1) across available pivot/tips.
/// - `level_matches`: whether `block_level == expected_level`.
/// - `missing_references`: missing pivot/tip hashes in deterministic order:
///   pivot first, then tips in provided order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagPivotTipsValidation {
    pub ok: bool,
    pub expected_level: u64,
    pub level_matches: bool,
    pub missing_references: Vec<H256>,
}

/// Maximum number of tips allowed on one DAG block.
///
/// This mirrors legacy `kDagBlockMaxTips` and is used by Rust verify prechecks
/// to preserve deterministic parity.
pub const DAG_BLOCK_MAX_TIPS: usize = 16;

/// Legacy C++ `DagManager::VerifyBlockReturnType::AheadBlock` value.
///
/// The Rust precheck returns legacy-compatible numeric codes because the CXX
/// bridge exposes plain structs, while the public C++ enum remains owned by the
/// existing DagManager API.
pub const DAG_VERIFY_REJECT_AHEAD_BLOCK: u32 = 2;

/// Legacy C++ `DagManager::VerifyBlockReturnType::FailedVdfVerification` value.
pub const DAG_VERIFY_REJECT_FAILED_VDF_VERIFICATION: u32 = 3;

/// Legacy C++ `DagManager::VerifyBlockReturnType::FutureBlock` value.
pub const DAG_VERIFY_REJECT_FUTURE_BLOCK: u32 = 4;

/// Legacy C++ `DagManager::VerifyBlockReturnType::NotEligible` value.
pub const DAG_VERIFY_REJECT_NOT_ELIGIBLE: u32 = 5;

/// Legacy C++ `DagManager::VerifyBlockReturnType::ExpiredBlock` value.
pub const DAG_VERIFY_REJECT_EXPIRED_BLOCK: u32 = 6;

/// Legacy C++ `DagManager::VerifyBlockReturnType::IncorrectTransactionsEstimation` value.
pub const DAG_VERIFY_REJECT_INCORRECT_TRANSACTIONS_ESTIMATION: u32 = 7;

/// Legacy C++ `DagManager::VerifyBlockReturnType::BlockTooBig` value.
pub const DAG_VERIFY_REJECT_BLOCK_TOO_BIG: u32 = 8;

/// Legacy C++ `DagManager::VerifyBlockReturnType::FailedTipsVerification` value.
pub const DAG_VERIFY_REJECT_FAILED_TIPS_VERIFICATION: u32 = 9;

/// Legacy C++ `DagManager::VerifyBlockReturnType::MissingTip` value.
pub const DAG_VERIFY_REJECT_MISSING_TIP: u32 = 10;

/// Native-only add-stage rejection for a block whose resolved reference
/// metadata implies a different level. This occurs after verification when
/// graph/storage facts change before publication and therefore follows the
/// legacy add-stage peer policy rather than `MissingTip` verification policy.
pub const DAG_VERIFY_REJECT_ADD_BLOCK_METADATA: u32 = 11;

/// Legacy C++ `DagManager::VerifyBlockReturnType::MissingTransaction` value.
pub const DAG_VERIFY_REJECT_MISSING_TRANSACTION: u32 = 1;

/// Rust DAG verification reason: continue validation.
pub const DAG_VERIFY_REASON_CONTINUE: u32 = 0;

/// Rust DAG verification reason: VRF key was not available.
pub const DAG_VERIFY_REASON_MISSING_VRF_KEY: u32 = 1;

/// Rust DAG verification reason: VDF proof did not validate.
pub const DAG_VERIFY_REASON_INVALID_VDF: u32 = 2;

/// Rust DAG verification reason: DPoS state for the block is not available.
pub const DAG_VERIFY_REASON_FUTURE_DPOS_SNAPSHOT: u32 = 3;

/// Rust DAG verification reason: block sender is not DPoS eligible.
pub const DAG_VERIFY_REASON_NOT_ELIGIBLE: u32 = 4;

/// VDF status: the VDF stage has not produced a fact yet.
pub const DAG_VERIFY_VDF_STATUS_NOT_CHECKED: u8 = 0;

/// VDF status: the VDF proof verified successfully.
pub const DAG_VERIFY_VDF_STATUS_VALID: u8 = 1;

/// VDF status: the VDF proof failed verification.
pub const DAG_VERIFY_VDF_STATUS_INVALID: u8 = 2;

/// DPoS status: the DPoS stage has not produced a fact yet.
pub const DAG_VERIFY_DPOS_STATUS_NOT_CHECKED: u8 = 0;

/// DPoS status: DPoS state for the proposal period is not available yet.
pub const DAG_VERIFY_DPOS_STATUS_SNAPSHOT_UNAVAILABLE: u8 = 1;

/// DPoS status: the sender is eligible for the proposal period.
pub const DAG_VERIFY_DPOS_STATUS_ELIGIBLE: u8 = 2;

/// DPoS status: the sender is not eligible for the proposal period.
pub const DAG_VERIFY_DPOS_STATUS_NOT_ELIGIBLE: u8 = 3;

/// Inputs for deterministic `DagManager::verifyBlock` prechecks.
///
/// This struct covers only checks that do not need transaction bodies, VDF
/// execution, DPOS state, gas estimation, events, or network effects. It is
/// intentionally codec- and storage-independent so bridge/runtime code can
/// provide lookup results without moving infrastructure concerns into the
/// consensus domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagVerifyPrecheckInput {
    pub block_level: u64,
    pub pivot: H256,
    pub tips: Vec<H256>,
    pub proposal_period_found: bool,
    pub proposal_period: u64,
    pub dag_expiry_level: u64,
}

/// Decision returned by deterministic `DagManager::verifyBlock` prechecks.
///
/// `continue_validation == true` means only this Rust precheck passed; callers
/// must continue the remaining transaction, VDF, DPOS, and gas checks before
/// returning the public C++ `Verified` result. When `continue_validation` is
/// false, `reject_code` is one of the legacy-compatible reject constants in
/// this module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagVerifyPrecheck {
    pub continue_validation: bool,
    pub reject_code: u32,
    pub proposal_period_found: bool,
    pub proposal_period: u64,
}

/// Inputs for deterministic transaction availability checks in
/// `DagManager::verifyBlock`.
///
/// C++ owns live transaction lookup. Rust owns the deterministic decision over
/// expected and resolved transaction counts so missing-transaction semantics
/// stay explicit and testable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagVerifyTransactionAvailabilityInput {
    pub expected_transactions: u64,
    pub resolved_transactions: u64,
}

/// Decision returned by deterministic transaction availability verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagVerifyTransactionAvailability {
    pub continue_validation: bool,
    pub reject_code: u32,
}

/// Transaction hash query plan for DAG manager C++ boundaries.
///
/// Rust owns deterministic hash selection while C++ still owns live
/// `Transaction` objects. The returned hashes preserve first-seen order so the
/// shim can query storage/pool without reimplementing ordering or dedup rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagTransactionQueryPlan {
    pub query_hashes: Vec<H256>,
}

/// Storage-backed precheck input for deterministic DAG block verification.
///
/// The proposal-period fact is intentionally not supplied by the bridge; this
/// helper reads it directly from `rustaxa-storage` before calling the pure
/// precheck planner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagVerifyPrecheckStorageInput {
    pub block_level: u64,
    pub pivot: H256,
    pub tips: Vec<H256>,
    pub dag_expiry_level: u64,
}

/// Derives frontier from a ghost path and current leaves.
///
/// Behavior mirrors legacy DagManager frontier rules:
/// - empty ghost path returns `{ pivot: 0, tips: [] }`
/// - non-empty path sets `pivot` to the last ghost-path hash
/// - `tips` contains leaves except `pivot`
///
/// Additional deterministic guarantees:
/// - tip order is preserved from `leaves` while removing only `pivot`.
pub fn derive_frontier(ghost_path: &[H256], leaves: &[H256]) -> DagFrontier {
    let Some(pivot) = ghost_path.last().copied() else {
        return DagFrontier {
            pivot: H256::zero(),
            tips: Vec::new(),
        };
    };

    let tips = leaves
        .iter()
        .copied()
        .filter(|hash| *hash != pivot)
        .collect::<Vec<_>>();

    DagFrontier { pivot, tips }
}

/// Validates expected block level and missing pivot/tip references from metadata.
///
/// This mirrors legacy DagManager logic:
/// - `expected_level` starts at `0`
/// - each found pivot/tip updates `expected_level = max(expected_level, level + 1)`
///   with `u64` wrapping addition to mirror legacy C++ unsigned arithmetic
/// - missing references are returned for caller-driven sync requests
/// - final `ok` requires both no missing references and matching block level
pub fn validate_pivot_tips_metadata(
    block_level: u64,
    pivot: DagReferenceMetadata,
    tips: &[DagReferenceMetadata],
) -> DagPivotTipsValidation {
    let mut expected_level = 0_u64;
    let mut missing_references = Vec::new();

    if pivot.found {
        expected_level = expected_level.max(pivot.level.wrapping_add(1));
    } else {
        missing_references.push(pivot.hash);
    }

    for tip in tips {
        if tip.found {
            expected_level = expected_level.max(tip.level.wrapping_add(1));
        } else {
            missing_references.push(tip.hash);
        }
    }

    let level_matches = block_level == expected_level;
    let ok = missing_references.is_empty() && level_matches;

    DagPivotTipsValidation {
        ok,
        expected_level,
        level_matches,
        missing_references,
    }
}

/// Runs deterministic `DagManager::verifyBlock` prechecks.
///
/// The order mirrors the deterministic portion of the legacy C++ verification
/// path: tip count/uniqueness, proposal-period availability, and expiry. The
/// public `Verified` result is deliberately not produced here because successful
/// prechecks are only permission to continue the remaining verification stages.
pub fn validate_dag_verify_precheck(input: DagVerifyPrecheckInput) -> DagVerifyPrecheck {
    let reject_code = if input.tips.len() > DAG_BLOCK_MAX_TIPS {
        Some(DAG_VERIFY_REJECT_FAILED_TIPS_VERIFICATION)
    } else {
        let mut unique_references = BTreeSet::from([input.pivot]);
        let has_duplicate_tip = input.tips.iter().any(|tip| !unique_references.insert(*tip));

        if has_duplicate_tip {
            Some(DAG_VERIFY_REJECT_FAILED_TIPS_VERIFICATION)
        } else if !input.proposal_period_found {
            Some(DAG_VERIFY_REJECT_AHEAD_BLOCK)
        } else if input.block_level < input.dag_expiry_level {
            Some(DAG_VERIFY_REJECT_EXPIRED_BLOCK)
        } else {
            None
        }
    };

    DagVerifyPrecheck {
        continue_validation: reject_code.is_none(),
        reject_code: reject_code.unwrap_or(0),
        proposal_period_found: input.proposal_period_found,
        proposal_period: input.proposal_period,
    }
}

/// Runs deterministic transaction availability checks for
/// `DagManager::verifyBlock`.
///
/// The helper returns only `MissingTransaction` or continue; VDF/DPOS checks
/// still run before gas validation to preserve legacy return ordering.
pub fn validate_dag_verify_transaction_availability(
    input: DagVerifyTransactionAvailabilityInput,
) -> DagVerifyTransactionAvailability {
    let reject_code = (input.resolved_transactions < input.expected_transactions)
        .then_some(DAG_VERIFY_REJECT_MISSING_TRANSACTION);

    DagVerifyTransactionAvailability {
        continue_validation: reject_code.is_none(),
        reject_code: reject_code.unwrap_or(0),
    }
}

/// Plans which DAG block transaction hashes still need live lookup.
///
/// Inputs:
/// - `block_transaction_hashes`: transaction hashes in canonical block order.
/// - `supplied_transaction_hashes`: hashes already supplied by the caller, for
///   example sidecar transactions received with a DAG block.
///
/// Output:
/// - hashes from `block_transaction_hashes` missing from the supplied set,
///   preserving first-seen block order and deduplicating duplicate query
///   hashes. Callers that need duplicate transaction references should rebuild
///   those references from the original block hash list after lookup.
pub fn plan_dag_verify_transaction_query(
    block_transaction_hashes: &[H256],
    supplied_transaction_hashes: &[H256],
) -> DagTransactionQueryPlan {
    let supplied = supplied_transaction_hashes
        .iter()
        .copied()
        .collect::<BTreeSet<_>>();
    let mut seen = BTreeSet::new();
    let mut query_hashes = Vec::new();
    for hash in block_transaction_hashes {
        if supplied.contains(hash) {
            continue;
        }
        if seen.insert(*hash) {
            query_hashes.push(*hash);
        }
    }
    DagTransactionQueryPlan { query_hashes }
}

/// Plans unique transaction lookups for non-finalized DAG sync payloads.
///
/// Inputs:
/// - `block_transaction_hashes`: transaction hashes grouped in the same DAG
///   block order C++ will use for sync payload materialization.
///
/// Output:
/// - unique transaction hashes, preserving first-seen block/order position.
pub fn plan_non_finalized_transaction_query(
    block_transaction_hashes: &[Vec<H256>],
) -> DagTransactionQueryPlan {
    let mut seen = BTreeSet::new();
    let mut query_hashes = Vec::new();
    for block in block_transaction_hashes {
        for hash in block {
            if seen.insert(*hash) {
                query_hashes.push(*hash);
            }
        }
    }
    DagTransactionQueryPlan { query_hashes }
}

/// Runs deterministic DAG block verification prechecks against Rust storage
/// facts and caller-supplied block metadata.
pub fn verify_precheck_from_storage(
    storage: &Storage,
    input: DagVerifyPrecheckStorageInput,
) -> Result<DagVerifyPrecheck> {
    let proposal_period = storage
        .dag()
        .proposal_period_at_level(input.block_level)
        .context("DAG_PROPOSAL_PERIOD_LOOKUP")?;
    Ok(validate_dag_verify_precheck(DagVerifyPrecheckInput {
        block_level: input.block_level,
        pivot: input.pivot,
        tips: input.tips,
        proposal_period_found: proposal_period.is_some(),
        proposal_period: proposal_period.unwrap_or(0),
        dag_expiry_level: input.dag_expiry_level,
    }))
}
