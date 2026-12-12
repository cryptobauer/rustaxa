//! Plans DAG add-block effects and verification gas and authorization policy.

use super::*;

/// Graph and storage observations for one DAG block.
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

/// Effects of block admission. A duplicate save succeeds without effects.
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

/// Transaction and tip gas estimates for the DAG and PBFT gas checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagVerifyGasInput {
    pub block_gas_estimation: u64,
    pub estimated_transactions_weight: u64,
    pub dag_gas_limit: u64,
    pub pbft_gas_limit: u64,
    pub tip_gas_estimations: Vec<DagTipGas>,
}

/// A nonzero rejection code identifies the first gas check that failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagVerifyGas {
    pub continue_validation: bool,
    pub reject_code: u32,
}

/// Key availability and eligible vote counts for VDF verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagVerifyVdfPrepareInput {
    pub vrf_key_found: bool,
    pub eligible_vote_count: u64,
    pub vdf_max_vote_count: u64,
}

/// Use the returned vote counts only when `continue_validation` is true.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagVerifyVdfPrepare {
    pub continue_validation: bool,
    pub reject_code: u32,
    pub reason_code: u32,
    pub vote_count: u64,
    pub max_vote_count: u64,
}

/// VDF and DPoS results after the VRF key check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagVerifyAuthorizationInput {
    pub vdf_valid: bool,
    pub dpos_snapshot_available: bool,
    pub dpos_eligible: bool,
}

/// The reason distinguishes causes that share a rejection code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagVerifyAuthorization {
    pub continue_validation: bool,
    pub reject_code: u32,
    pub reason_code: u32,
}

/// Staged VDF and DPoS results for one DAG block.
///
/// Inputs:
/// - `vrf_key_found`: whether the sender has a VRF key for the proposal period.
/// - `sender_eligible_vote_count`: sender vote count used by VDF sortition.
/// - `vdf_sortition_max_vote_count`: period-effective max vote count used by VDF sortition.
/// - `vdf_status`: one of the `DAG_VERIFY_VDF_STATUS_*` constants.
/// - `dpos_status`: one of the `DAG_VERIFY_DPOS_STATUS_*` constants.
///
/// A `*_NOT_CHECKED` status leaves a check pending. A decision to continue
/// can therefore require another stage of verification.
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
/// FinalChain supplies the key and counts for the same proposal period and
/// sender. The verification session retains the key for the VDF check.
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

/// Prepares the VDF inputs for DAG block verification.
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

/// Run after transaction availability, VDF and DPoS checks to preserve error
/// order. Supply one entry per tip, including missing tips. The entry count
/// determines whether the aggregate PBFT gas check runs.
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

/// For a save, check for a duplicate before expiry and missing references.
/// When `save` is false, request only a graph update.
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

/// Check authorization after transaction availability and before gas.
/// An invalid VDF takes precedence over missing DPoS state or ineligibility.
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

/// Check the VRF key before the proof and the proof before eligibility.
/// Unchecked stages can still produce a decision to continue.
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
