//! Checks the next required block validation fact and advances the session.

use super::*;

/// Stateful PBFT block-validation session owned by Rust.
///
/// Purpose:
/// - Wraps `plan_pbft_manager_block_validation` so proposal and sync callers
///   share one Rust-owned validation cursor instead of mutating bridge facts in
///   separate C++ loops.
///
/// Inputs/outputs:
/// - Constructed from the initial compact validation fact bundle.
/// - `next_pbft_manager_block_validation_session` returns the next requested
///   check or terminal plan.
/// - `report_pbft_manager_block_validation_session_check` applies the result
///   of the requested live check and immediately returns the next plan.
///
/// Invariants and edge behavior:
/// - C++ may only report a status for the check Rust most recently requested.
/// - Reporting `NotChecked` is only accepted as a retry reset for the pending
///   FinalChain hash check after a wait-for-finalization outcome.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerBlockValidationSession {
    /// Current accumulated validation facts.
    pub fact: PbftManagerBlockValidationFact,
    pub(super) pending_check: Option<PbftManagerBlockValidationNextCheck>,
}

/// Plans the next step of PBFT block validation.
///
/// The planner is a side-effect-free state machine: C++ supplies the latest
/// validation fact bundle, Rust requests the next live check, and C++ reports
/// that result back into the next call. The accepted/rejected outcome is
/// therefore Rust-owned even while live PBFT chain, FinalChain, reward-vote,
/// pillar, and DAG objects remain outside Rust. Extra-data presence and its
/// pillar-hash shape are immutable inputs rejected directly after reward-vote
/// validation, before any pillar or DAG executor check is requested.
#[must_use]
pub fn plan_pbft_manager_block_validation(
    fact: PbftManagerBlockValidationFact,
) -> PbftManagerBlockValidationPlan {
    if fact.pbft_chain_status == PbftManagerBlockValidationFactStatus::Unknown
        || fact.final_chain_hash_status == PbftManagerBlockValidationFactStatus::Unknown
        || fact.reward_votes_status == PbftManagerBlockValidationFactStatus::Unknown
        || fact.pillar_block_status == PbftManagerBlockValidationFactStatus::Unknown
        || fact.dag_order_status == PbftManagerBlockValidationFactStatus::Unknown
        || fact.dag_weight_status == PbftManagerBlockValidationFactStatus::Unknown
    {
        return pbft_manager_block_validation_contract_error(
            "PBFT_MANAGER_BLOCK_VALIDATION_UNKNOWN_FACT_STATUS",
        );
    }

    match fact.pbft_chain_status {
        PbftManagerBlockValidationFactStatus::NotChecked => {
            return pbft_manager_block_validation_run_check(
                PbftManagerBlockValidationNextCheck::CheckPbftChain,
            );
        }
        PbftManagerBlockValidationFactStatus::Valid => {}
        PbftManagerBlockValidationFactStatus::Invalid
        | PbftManagerBlockValidationFactStatus::Missing => {
            return pbft_manager_block_validation_reject(
                PbftManagerBlockValidationStatus::PbftChainInvalid,
                "PBFT_MANAGER_BLOCK_VALIDATION_PBFT_CHAIN_INVALID",
            );
        }
        PbftManagerBlockValidationFactStatus::NotRequired
        | PbftManagerBlockValidationFactStatus::Unknown => {
            return pbft_manager_block_validation_contract_error(
                "PBFT_MANAGER_BLOCK_VALIDATION_PBFT_CHAIN_STATUS_INVALID",
            );
        }
    }

    match fact.final_chain_hash_status {
        PbftManagerBlockValidationFactStatus::NotChecked => {
            return pbft_manager_block_validation_run_check(
                PbftManagerBlockValidationNextCheck::ValidateFinalChainHash,
            );
        }
        PbftManagerBlockValidationFactStatus::Valid => {}
        PbftManagerBlockValidationFactStatus::Missing => {
            return PbftManagerBlockValidationPlan {
                action: PbftManagerBlockValidationAction::WaitForFinalization,
                status: PbftManagerBlockValidationStatus::FinalChainHashMissing,
                next_check: PbftManagerBlockValidationNextCheck::ValidateFinalChainHash,
                error_code: "PBFT_MANAGER_BLOCK_VALIDATION_FINAL_CHAIN_HASH_MISSING",
            };
        }
        PbftManagerBlockValidationFactStatus::Invalid => {
            return pbft_manager_block_validation_reject(
                PbftManagerBlockValidationStatus::FinalChainHashInvalid,
                "PBFT_MANAGER_BLOCK_VALIDATION_FINAL_CHAIN_HASH_INVALID",
            );
        }
        PbftManagerBlockValidationFactStatus::NotRequired
        | PbftManagerBlockValidationFactStatus::Unknown => {
            return pbft_manager_block_validation_contract_error(
                "PBFT_MANAGER_BLOCK_VALIDATION_FINAL_CHAIN_STATUS_INVALID",
            );
        }
    }

    match fact.reward_votes_status {
        PbftManagerBlockValidationFactStatus::NotChecked => {
            return pbft_manager_block_validation_run_check(
                PbftManagerBlockValidationNextCheck::CheckRewardVotes,
            );
        }
        PbftManagerBlockValidationFactStatus::Valid => {}
        PbftManagerBlockValidationFactStatus::Invalid
        | PbftManagerBlockValidationFactStatus::Missing => {
            return pbft_manager_block_validation_reject(
                PbftManagerBlockValidationStatus::RewardVotesInvalid,
                "PBFT_MANAGER_BLOCK_VALIDATION_REWARD_VOTES_INVALID",
            );
        }
        PbftManagerBlockValidationFactStatus::NotRequired
        | PbftManagerBlockValidationFactStatus::Unknown => {
            return pbft_manager_block_validation_contract_error(
                "PBFT_MANAGER_BLOCK_VALIDATION_REWARD_VOTES_STATUS_INVALID",
            );
        }
    }

    if fact.extra_data_required != fact.extra_data_present {
        return pbft_manager_block_validation_reject(
            PbftManagerBlockValidationStatus::ExtraDataInvalid,
            "PBFT_MANAGER_BLOCK_VALIDATION_EXTRA_DATA_PRESENCE_INVALID",
        );
    }
    if fact.extra_data_pillar_hash_present != fact.pillar_block_required {
        return pbft_manager_block_validation_reject(
            PbftManagerBlockValidationStatus::ExtraDataInvalid,
            "PBFT_MANAGER_BLOCK_VALIDATION_EXTRA_DATA_PILLAR_HASH_INVALID",
        );
    }

    if fact.pillar_block_required {
        match fact.pillar_block_status {
            PbftManagerBlockValidationFactStatus::NotChecked => {
                return pbft_manager_block_validation_run_check(
                    PbftManagerBlockValidationNextCheck::ValidatePillarBlock,
                );
            }
            PbftManagerBlockValidationFactStatus::Valid => {}
            PbftManagerBlockValidationFactStatus::Invalid
            | PbftManagerBlockValidationFactStatus::Missing => {
                return pbft_manager_block_validation_reject(
                    PbftManagerBlockValidationStatus::PillarBlockInvalid,
                    "PBFT_MANAGER_BLOCK_VALIDATION_PILLAR_BLOCK_INVALID",
                );
            }
            PbftManagerBlockValidationFactStatus::NotRequired
            | PbftManagerBlockValidationFactStatus::Unknown => {
                return pbft_manager_block_validation_contract_error(
                    "PBFT_MANAGER_BLOCK_VALIDATION_PILLAR_BLOCK_STATUS_INVALID",
                );
            }
        }
    } else if fact.pillar_block_status == PbftManagerBlockValidationFactStatus::NotChecked {
        // Normalize not-required checks so the C++ executor does not need to
        // report unused facts for non-pillar periods.
    } else if fact.pillar_block_status != PbftManagerBlockValidationFactStatus::NotRequired {
        return pbft_manager_block_validation_contract_error(
            "PBFT_MANAGER_BLOCK_VALIDATION_UNEXPECTED_PILLAR_BLOCK_STATUS",
        );
    }

    if fact.pivot_is_null || !fact.dag_order_required {
        return pbft_manager_block_validation_accept();
    }

    match fact.dag_order_status {
        PbftManagerBlockValidationFactStatus::NotChecked => {
            return pbft_manager_block_validation_run_check(
                PbftManagerBlockValidationNextCheck::CheckDagOrder,
            );
        }
        PbftManagerBlockValidationFactStatus::Valid => {}
        PbftManagerBlockValidationFactStatus::Missing => {
            return pbft_manager_block_validation_reject(
                PbftManagerBlockValidationStatus::DagOrderMissing,
                "PBFT_MANAGER_BLOCK_VALIDATION_DAG_ORDER_MISSING",
            );
        }
        PbftManagerBlockValidationFactStatus::Invalid => {
            return pbft_manager_block_validation_reject(
                PbftManagerBlockValidationStatus::DagOrderInvalid,
                "PBFT_MANAGER_BLOCK_VALIDATION_DAG_ORDER_INVALID",
            );
        }
        PbftManagerBlockValidationFactStatus::NotRequired
        | PbftManagerBlockValidationFactStatus::Unknown => {
            return pbft_manager_block_validation_contract_error(
                "PBFT_MANAGER_BLOCK_VALIDATION_DAG_ORDER_STATUS_INVALID",
            );
        }
    }

    match fact.dag_weight_status {
        PbftManagerBlockValidationFactStatus::NotChecked => {
            return pbft_manager_block_validation_contract_error(
                "PBFT_MANAGER_BLOCK_VALIDATION_DAG_WEIGHT_NOT_CHECKED",
            );
        }
        PbftManagerBlockValidationFactStatus::Valid => {}
        PbftManagerBlockValidationFactStatus::NotRequired => {}
        PbftManagerBlockValidationFactStatus::Missing => {
            return pbft_manager_block_validation_contract_error(
                "PBFT_MANAGER_BLOCK_VALIDATION_DAG_WEIGHT_MISSING",
            );
        }
        PbftManagerBlockValidationFactStatus::Invalid => {
            return pbft_manager_block_validation_reject(
                PbftManagerBlockValidationStatus::DagWeightInvalid,
                "PBFT_MANAGER_BLOCK_VALIDATION_DAG_WEIGHT_INVALID",
            );
        }
        PbftManagerBlockValidationFactStatus::Unknown => {
            return pbft_manager_block_validation_contract_error(
                "PBFT_MANAGER_BLOCK_VALIDATION_DAG_WEIGHT_STATUS_INVALID",
            );
        }
    }

    pbft_manager_block_validation_accept()
}

/// Creates a Rust-owned PBFT block-validation session from initial facts.
#[must_use]
pub fn create_pbft_manager_block_validation_session(
    fact: PbftManagerBlockValidationFact,
) -> PbftManagerBlockValidationSession {
    PbftManagerBlockValidationSession {
        fact,
        pending_check: None,
    }
}

/// Returns the next plan for a Rust-owned PBFT block-validation session.
#[must_use]
pub fn next_pbft_manager_block_validation_session(
    session: &mut PbftManagerBlockValidationSession,
) -> PbftManagerBlockValidationPlan {
    let plan = plan_pbft_manager_block_validation(session.fact.clone());
    session.pending_check = match plan.action {
        PbftManagerBlockValidationAction::RunCheck
        | PbftManagerBlockValidationAction::WaitForFinalization => Some(plan.next_check),
        _ => None,
    };
    plan
}

/// Applies one live-check report and returns the next PBFT block-validation plan.
#[must_use]
pub fn report_pbft_manager_block_validation_session_check(
    session: &mut PbftManagerBlockValidationSession,
    status: PbftManagerBlockValidationFactStatus,
) -> PbftManagerBlockValidationPlan {
    let Some(pending_check) = session.pending_check else {
        return pbft_manager_block_validation_contract_error(
            "PBFT_MANAGER_BLOCK_VALIDATION_SESSION_NO_PENDING_CHECK",
        );
    };

    if status == PbftManagerBlockValidationFactStatus::Unknown {
        return pbft_manager_block_validation_contract_error(
            "PBFT_MANAGER_BLOCK_VALIDATION_SESSION_UNKNOWN_STATUS",
        );
    }
    if status == PbftManagerBlockValidationFactStatus::NotRequired {
        return pbft_manager_block_validation_contract_error(
            "PBFT_MANAGER_BLOCK_VALIDATION_SESSION_NOT_REQUIRED_REPORT",
        );
    }
    if status == PbftManagerBlockValidationFactStatus::NotChecked
        && pending_check != PbftManagerBlockValidationNextCheck::ValidateFinalChainHash
    {
        return pbft_manager_block_validation_contract_error(
            "PBFT_MANAGER_BLOCK_VALIDATION_SESSION_INVALID_RETRY_RESET",
        );
    }

    match pending_check {
        PbftManagerBlockValidationNextCheck::CheckPbftChain => {
            session.fact.pbft_chain_status = status;
        }
        PbftManagerBlockValidationNextCheck::ValidateFinalChainHash => {
            session.fact.final_chain_hash_status = status;
        }
        PbftManagerBlockValidationNextCheck::CheckRewardVotes => {
            session.fact.reward_votes_status = status;
        }
        PbftManagerBlockValidationNextCheck::ValidateExtraData => {
            return pbft_manager_block_validation_contract_error(
                "PBFT_MANAGER_BLOCK_VALIDATION_SESSION_RETIRED_EXTRA_DATA_CHECK",
            );
        }
        PbftManagerBlockValidationNextCheck::ValidatePillarBlock => {
            session.fact.pillar_block_status = status;
        }
        PbftManagerBlockValidationNextCheck::CheckDagOrder => {
            session.fact.dag_order_status = status;
        }
        PbftManagerBlockValidationNextCheck::CheckDagWeight => {
            return pbft_manager_block_validation_contract_error(
                "PBFT_MANAGER_BLOCK_VALIDATION_SESSION_RETIRED_DAG_WEIGHT_CHECK",
            );
        }
        PbftManagerBlockValidationNextCheck::None
        | PbftManagerBlockValidationNextCheck::Unknown => {
            return pbft_manager_block_validation_contract_error(
                "PBFT_MANAGER_BLOCK_VALIDATION_SESSION_INVALID_PENDING_CHECK",
            );
        }
    }

    session.pending_check = None;
    next_pbft_manager_block_validation_session(session)
}

fn pbft_manager_block_validation_run_check(
    next_check: PbftManagerBlockValidationNextCheck,
) -> PbftManagerBlockValidationPlan {
    PbftManagerBlockValidationPlan {
        action: PbftManagerBlockValidationAction::RunCheck,
        status: PbftManagerBlockValidationStatus::Pending,
        next_check,
        error_code: "",
    }
}

fn pbft_manager_block_validation_accept() -> PbftManagerBlockValidationPlan {
    PbftManagerBlockValidationPlan {
        action: PbftManagerBlockValidationAction::Accept,
        status: PbftManagerBlockValidationStatus::Accepted,
        next_check: PbftManagerBlockValidationNextCheck::None,
        error_code: "",
    }
}

fn pbft_manager_block_validation_reject(
    status: PbftManagerBlockValidationStatus,
    error_code: &'static str,
) -> PbftManagerBlockValidationPlan {
    PbftManagerBlockValidationPlan {
        action: PbftManagerBlockValidationAction::Reject,
        status,
        next_check: PbftManagerBlockValidationNextCheck::None,
        error_code,
    }
}

fn pbft_manager_block_validation_contract_error(
    error_code: &'static str,
) -> PbftManagerBlockValidationPlan {
    PbftManagerBlockValidationPlan {
        action: PbftManagerBlockValidationAction::ContractError,
        status: PbftManagerBlockValidationStatus::InvalidBridgeFacts,
        next_check: PbftManagerBlockValidationNextCheck::None,
        error_code,
    }
}
