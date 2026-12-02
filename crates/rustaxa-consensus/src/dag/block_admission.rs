//! Plans DAG add-block effects and verification gas and authorization policy.

use super::*;

/// Facts required to plan one `DagManager::addDagBlock` execution.
///
/// C++ still sources live graph/reference facts while the add-block executor is migrating. Rust owns the protocol
/// decision over those facts and returns explicit side-effect flags so the shim executes storage, graph, legacy mirror,
/// event, and gossip effects in a typed order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagAddBlockEffectInput {
    pub save: bool,
    pub proposed: bool,
    pub block_exists: bool,
    pub block_level: u64,
    pub dag_expiry_level: u64,
    pub references_available: bool,
    pub missing_references: Vec<H256>,
}

/// Typed side-effect plan for `DagManager::addDagBlock`.
///
/// `accepted` mirrors the public C++ return status. When `accepted` is true, C++ executes only the effect flags set by
/// Rust. Duplicate blocks are accepted with no effects, matching the legacy idempotent save path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagAddBlockEffectPlan {
    pub accepted: bool,
    pub duplicate: bool,
    pub expired: bool,
    pub persist_transactions: bool,
    pub persist_block: bool,
    pub add_to_graph: bool,
    pub emit_verified: bool,
    pub gossip: bool,
    pub proposed: bool,
    pub missing_references: Vec<H256>,
}

/// Inputs for deterministic gas checks in `DagManager::verifyBlock`.
///
/// C++ still owns live transaction lookup and EVM-backed transaction gas
/// estimation. Rust owns the deterministic decision over the resulting counts,
/// weights, DAG/PBFT gas limits, and tip gas metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagVerifyGasInput {
    pub block_gas_estimation: u64,
    pub estimated_transactions_weight: u64,
    pub dag_gas_limit: u64,
    pub pbft_gas_limit: u64,
    pub tip_gas_estimations: Vec<DagTipGas>,
}

/// Decision returned by deterministic gas verification.
///
/// `continue_validation == true` means gas checks passed. When false,
/// `reject_code` is a legacy-compatible
/// `DagManager::VerifyBlockReturnType` value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagVerifyGas {
    pub continue_validation: bool,
    pub reject_code: u32,
}

/// Inputs for preparing VDF verification in `DagManager::verifyBlock`.
///
/// C++ still owns live VRF-key lookup and DPoS vote-count/max-vote reads. Rust
/// owns the deterministic decision for missing VRF keys and carries the
/// supplied VDF vote counts to the remaining C++ VDF verifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagVerifyVdfPrepareInput {
    pub vrf_key_found: bool,
    pub eligible_vote_count: u64,
    pub vdf_max_vote_count: u64,
}

/// VDF verification preparation result.
///
/// When `continue_validation` is true, C++ must use `vote_count` and
/// `max_vote_count` for the C++ VDF verifier. When false, `reject_code` is a
/// legacy-compatible `VerifyBlockReturnType` value and `reason_code` explains
/// the Rust decision for tests and diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagVerifyVdfPrepare {
    pub continue_validation: bool,
    pub reject_code: u32,
    pub reason_code: u32,
    pub vote_count: u64,
    pub max_vote_count: u64,
}

/// Inputs for deterministic authorization decisions in
/// `DagManager::verifyBlock`.
///
/// C++ still performs live VDF verification and DPoS state access. Rust owns
/// the ordering that maps those outcomes to legacy `VerifyBlockReturnType`
/// values. Missing VRF-key handling belongs to `prepare_dag_verify_vdf`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagVerifyAuthorizationInput {
    pub vdf_valid: bool,
    pub dpos_snapshot_available: bool,
    pub dpos_eligible: bool,
}

/// Decision returned by deterministic DAG block authorization verification.
///
/// `reason_code` is not a public C++ API value. It exists so bridge and Rust
/// tests can distinguish why one legacy reject code was selected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagVerifyAuthorization {
    pub continue_validation: bool,
    pub reject_code: u32,
    pub reason_code: u32,
}

/// Staged VDF and DPoS fact envelope for `DagManager::verifyBlock`.
///
/// Inputs:
/// - `vrf_key_found`: whether the sender has a VRF key for the proposal period.
/// - `sender_eligible_vote_count`: sender vote count used by VDF sortition.
/// - `vdf_sortition_max_vote_count`: period-effective max vote count used by VDF sortition.
/// - `vdf_status`: one of the `DAG_VERIFY_VDF_STATUS_*` constants.
/// - `dpos_status`: one of the `DAG_VERIFY_DPOS_STATUS_*` constants.
///
/// This type is deliberately fact-only and supports staged collection. A
/// `*_NOT_CHECKED` status means that dependency has not produced a fact yet,
/// not that it succeeded. Application-owned leaf ports perform physical
/// VRF/VDF or concrete-state lookups, while Rust owns fact correlation and the
/// deterministic reject ordering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagVerifyVdfDposFacts {
    pub vrf_key_found: bool,
    pub sender_eligible_vote_count: u64,
    pub vdf_sortition_max_vote_count: u64,
    pub vdf_status: u8,
    pub dpos_status: u8,
}

/// DPoS and VRF facts collected for DAG VDF authorization.
///
/// Inputs are collected from FinalChain state for one `(proposal_period,
/// sender)` pair. The optional `vrf_key` is retained by the Rust DAG cursor
/// after authorization and consumed only by cursor-bound Rust VDF verification;
/// it is not returned through CXX.
///
/// Output invariants:
/// - `vrf_key_found` is true exactly when `vrf_key` contains a key.
/// - `sender_eligible_vote_count` and `vdf_sortition_max_vote_count` are the
///   vote values to pass to VDF sortition verification when a key exists and a
///   DPoS snapshot is available.
/// - `eligibility_status` is a `DAG_VERIFY_DPOS_STATUS_*` value and represents
///   missing snapshots as data rather than an infrastructure error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagDposAuthorizationFacts {
    pub vrf_key: Option<[u8; 32]>,
    pub vrf_key_found: bool,
    pub sender_eligible_vote_count: u64,
    pub vdf_sortition_max_vote_count: u64,
    pub eligibility_status: u8,
}

/// Decision returned for the VDF and DPoS authorization stage.
///
/// Output invariants:
/// - missing VRF key and invalid VDF both map to legacy
///   `FailedVdfVerification`, distinguished by `reason_code`.
/// - unavailable DPoS state maps to `FutureBlock`.
/// - DPoS ineligibility maps to `NotEligible`.
/// - successful results pass through the exact vote counts supplied in the
///   input for diagnostics and compatibility checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagVerifyVdfDposDecision {
    pub continue_validation: bool,
    pub reject_code: u32,
    pub reason_code: u32,
    pub vote_count: u64,
    pub max_vote_count: u64,
}

/// Prepares deterministic VDF inputs for `DagManager::verifyBlock`.
///
/// Missing VRF key is a consensus reject. On success, this returns the vote
/// count and max-vote count supplied by the current DPoS data source.
pub fn prepare_dag_verify_vdf(input: DagVerifyVdfPrepareInput) -> DagVerifyVdfPrepare {
    let reject_code = if !input.vrf_key_found {
        DAG_VERIFY_REJECT_FAILED_VDF_VERIFICATION
    } else {
        0
    };

    DagVerifyVdfPrepare {
        continue_validation: reject_code == 0,
        reject_code,
        reason_code: if reject_code == 0 {
            DAG_VERIFY_REASON_CONTINUE
        } else {
            DAG_VERIFY_REASON_MISSING_VRF_KEY
        },
        vote_count: input.eligible_vote_count,
        max_vote_count: input.vdf_max_vote_count,
    }
}

/// Runs deterministic gas checks for `DagManager::verifyBlock`.
///
/// This must be called after transaction availability, VDF, and DPOS checks to
/// preserve legacy `verifyBlock` return ordering. Tip count is derived from the
/// provided tip metadata so callers cannot accidentally bypass missing-tip or
/// aggregate-gas checks by passing inconsistent counts.
pub fn validate_dag_verify_gas(input: DagVerifyGasInput) -> DagVerifyGas {
    let reject_code = if input.block_gas_estimation > input.dag_gas_limit {
        Some(DAG_VERIFY_REJECT_BLOCK_TOO_BIG)
    } else if input.estimated_transactions_weight != input.block_gas_estimation {
        Some(DAG_VERIFY_REJECT_INCORRECT_TRANSACTIONS_ESTIMATION)
    } else if exceeds_pbft_dag_count(
        input.tip_gas_estimations.len() as u64,
        input.dag_gas_limit,
        input.pbft_gas_limit,
    ) {
        let mut total_gas = input.block_gas_estimation;
        for tip in input.tip_gas_estimations {
            if !tip.found {
                return DagVerifyGas {
                    continue_validation: false,
                    reject_code: DAG_VERIFY_REJECT_MISSING_TIP,
                };
            }
            total_gas = total_gas.wrapping_add(tip.gas_estimation);
        }
        (total_gas > input.pbft_gas_limit).then_some(DAG_VERIFY_REJECT_BLOCK_TOO_BIG)
    } else {
        None
    };

    DagVerifyGas {
        continue_validation: reject_code.is_none(),
        reject_code: reject_code.unwrap_or(0),
    }
}

/// Plans add-block side effects from explicit graph/storage facts.
///
/// This function performs no storage writes, graph mutation, logging, event emission, or network gossip. It centralizes
/// the add-block branch decisions so the C++ shim becomes an executor for Rust-returned effects while live graph and
/// network ownership are still outside the current migration boundary.
pub fn plan_dag_add_block_effects(input: DagAddBlockEffectInput) -> DagAddBlockEffectPlan {
    if input.save && input.block_exists {
        return DagAddBlockEffectPlan {
            accepted: true,
            duplicate: true,
            expired: false,
            persist_transactions: false,
            persist_block: false,
            add_to_graph: false,
            emit_verified: false,
            gossip: false,
            proposed: input.proposed,
            missing_references: Vec::new(),
        };
    }

    if input.save && input.block_level < input.dag_expiry_level {
        return DagAddBlockEffectPlan {
            accepted: false,
            duplicate: false,
            expired: true,
            persist_transactions: false,
            persist_block: false,
            add_to_graph: false,
            emit_verified: false,
            gossip: false,
            proposed: input.proposed,
            missing_references: Vec::new(),
        };
    }

    if input.save && !input.references_available {
        return DagAddBlockEffectPlan {
            accepted: false,
            duplicate: false,
            expired: false,
            persist_transactions: false,
            persist_block: false,
            add_to_graph: false,
            emit_verified: false,
            gossip: false,
            proposed: input.proposed,
            missing_references: input.missing_references,
        };
    }

    DagAddBlockEffectPlan {
        accepted: true,
        duplicate: false,
        expired: false,
        persist_transactions: input.save,
        persist_block: input.save,
        add_to_graph: true,
        emit_verified: input.save,
        gossip: input.save,
        proposed: input.proposed,
        missing_references: Vec::new(),
    }
}

/// Runs deterministic authorization checks for `DagManager::verifyBlock`.
///
/// This must be called after transaction availability and before gas checks to
/// preserve legacy return ordering. Invalid VDF proof maps to
/// `FailedVdfVerification`; DPoS state unavailability maps to `FutureBlock`;
/// ineligible validators map to `NotEligible`.
pub fn validate_dag_verify_authorization(
    input: DagVerifyAuthorizationInput,
) -> DagVerifyAuthorization {
    let (reject_code, reason_code) = if !input.vdf_valid {
        (
            DAG_VERIFY_REJECT_FAILED_VDF_VERIFICATION,
            DAG_VERIFY_REASON_INVALID_VDF,
        )
    } else if !input.dpos_snapshot_available {
        (
            DAG_VERIFY_REJECT_FUTURE_BLOCK,
            DAG_VERIFY_REASON_FUTURE_DPOS_SNAPSHOT,
        )
    } else if !input.dpos_eligible {
        (
            DAG_VERIFY_REJECT_NOT_ELIGIBLE,
            DAG_VERIFY_REASON_NOT_ELIGIBLE,
        )
    } else {
        (0, DAG_VERIFY_REASON_CONTINUE)
    };

    DagVerifyAuthorization {
        continue_validation: reject_code == 0,
        reject_code,
        reason_code,
    }
}

/// Runs the staged deterministic VDF and DPoS authorization decision.
///
/// The input contains facts gathered by the current runtime boundary. This
/// function centralizes consensus reject ordering so shims do not encode that
/// policy while VDF, FinalChain, and DPoS data access are still migrating.
pub fn decide_dag_verify_vdf_dpos_authorization(
    facts: DagVerifyVdfDposFacts,
) -> DagVerifyVdfDposDecision {
    let (reject_code, reason_code) = if !facts.vrf_key_found {
        (
            DAG_VERIFY_REJECT_FAILED_VDF_VERIFICATION,
            DAG_VERIFY_REASON_MISSING_VRF_KEY,
        )
    } else if facts.vdf_status == DAG_VERIFY_VDF_STATUS_INVALID {
        (
            DAG_VERIFY_REJECT_FAILED_VDF_VERIFICATION,
            DAG_VERIFY_REASON_INVALID_VDF,
        )
    } else if facts.dpos_status == DAG_VERIFY_DPOS_STATUS_SNAPSHOT_UNAVAILABLE {
        (
            DAG_VERIFY_REJECT_FUTURE_BLOCK,
            DAG_VERIFY_REASON_FUTURE_DPOS_SNAPSHOT,
        )
    } else if facts.dpos_status == DAG_VERIFY_DPOS_STATUS_NOT_ELIGIBLE {
        (
            DAG_VERIFY_REJECT_NOT_ELIGIBLE,
            DAG_VERIFY_REASON_NOT_ELIGIBLE,
        )
    } else {
        (0, DAG_VERIFY_REASON_CONTINUE)
    };

    DagVerifyVdfDposDecision {
        continue_validation: reject_code == 0,
        reject_code,
        reason_code,
        vote_count: facts.sender_eligible_vote_count,
        max_vote_count: facts.vdf_sortition_max_vote_count,
    }
}
