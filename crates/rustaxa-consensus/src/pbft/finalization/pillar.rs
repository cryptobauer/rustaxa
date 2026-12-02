//! Checks the pillar prerequisite and records the finalization report.

use super::*;

/// Pre-intent action requested by Rust before finalization storage bytes are built.
///
/// Pillar finalization mutates `PeriodData` by attaching the above-threshold
/// pillar votes that must be included in the canonical period-data RLP. That
/// makes it a preflight contract: Rust decides whether the C++ pillar executor
/// must run before the normal finalization intent is created.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftFinalizationPillarPreflightAction {
    /// No pillar finalization side effect is required before intent planning.
    None,
    /// Finalize the pillar block referenced by PBFT extra data.
    FinalizePillarBlock,
}

impl PbftFinalizationPillarPreflightAction {
    /// Stable bridge code for C++.
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::None => 0,
            Self::FinalizePillarBlock => 1,
        }
    }

    /// Decodes a stable bridge action code from C++.
    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::None),
            1 => Some(Self::FinalizePillarBlock),
            _ => None,
        }
    }
}

/// Status for the Rust-owned pillar preflight contract.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftFinalizationPillarPreflightStatus {
    /// Preflight completed or no preflight side effect is required.
    Accepted,
    /// No preflight side effect is required for this block.
    NotRequired,
    /// The PBFT block is already in chain, so preflight must not run.
    BlockAlreadyInChain,
    /// A required pillar block hash was not supplied.
    MissingPillarBlockHash,
    /// A caller reported an action that Rust did not request.
    ActionMismatch,
    /// The requested pillar finalization executor failed.
    ActionFailed,
    /// The report's PBFT block identity did not match the preflight plan.
    BlockMismatch,
    /// The report's pillar block identity did not match the preflight plan.
    PillarBlockMismatch,
    /// Pillar finalization reported success without any accepted pillar votes.
    EmptyPillarVotes,
    /// Unknown bridge action or otherwise invalid report.
    ContractError,
}

impl PbftFinalizationPillarPreflightStatus {
    /// Stable bridge code for C++.
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Accepted => 0,
            Self::NotRequired => 1,
            Self::BlockAlreadyInChain => 2,
            Self::MissingPillarBlockHash => 3,
            Self::ActionMismatch => 4,
            Self::ActionFailed => 5,
            Self::BlockMismatch => 6,
            Self::PillarBlockMismatch => 7,
            Self::EmptyPillarVotes => 8,
            Self::ContractError => 255,
        }
    }
}

/// Facts Rust needs to decide whether pillar finalization must run before intent planning.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PbftFinalizationPillarPreflightFact {
    /// PBFT candidate block hash.
    pub pbft_block_hash: H256,
    /// PBFT candidate period.
    pub block_period: u64,
    /// True when the PBFT block is already persisted and only duplicate resume may run.
    pub block_in_chain: bool,
    /// True when the current hardfork period requires finalizing the included pillar block.
    pub pillar_finalization_required: bool,
    /// True when PBFT extra data carries a pillar block hash for the executor.
    pub has_pillar_block_hash: bool,
    /// Included pillar block hash, or zero when absent.
    pub pillar_block_hash: H256,
    /// True when the caller has already finalized the pillar dependency.
    pub pillar_block_finalized: bool,
}

/// Rust preflight plan for pillar finalization before normal finalization intent construction.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftFinalizationPillarPreflightPlan {
    /// PBFT candidate block hash.
    pub pbft_block_hash: H256,
    /// PBFT candidate period.
    pub block_period: u64,
    /// Included pillar block hash expected from the executor report.
    pub pillar_block_hash: H256,
    /// Side effect requested from the C++ pillar executor.
    pub action: PbftFinalizationPillarPreflightAction,
    /// Whether the executor must finalize the pillar block and attach pillar votes to period data.
    pub finalize_pillar_block: bool,
    /// Whether the preflight contract is valid and may continue.
    pub accepted: bool,
    /// Stable status for bridge callers.
    pub status: PbftFinalizationPillarPreflightStatus,
    /// Stable error code, empty on success.
    pub error_code: String,
}

/// C++ report for the Rust-owned pillar preflight action.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftFinalizationPillarPreflightReport {
    /// Action the executor believes it ran.
    pub action: PbftFinalizationPillarPreflightAction,
    /// Whether the action completed successfully.
    pub success: bool,
    /// Optional executor status code. Zero means success for current callers.
    pub status: u8,
    /// Optional executor error code.
    pub error_code: String,
    /// PBFT candidate period observed by the executor.
    pub block_period: u64,
    /// PBFT candidate block hash observed by the executor.
    pub pbft_block_hash: H256,
    /// Pillar block hash finalized by the executor.
    pub pillar_block_hash: H256,
    /// Number of above-threshold pillar votes attached to period data.
    pub pillar_vote_count: u64,
}

/// Plans the pillar preflight side effect that must run before finalization intent construction.
///
/// The normal finalization intent stores canonical period-data bytes. For PBFT
/// periods that include a pillar block dependency, those bytes are only final
/// after the pillar executor returns the above-threshold votes and C++ attaches
/// them to `PeriodData`. Rust owns that ordering through this preflight plan
/// while C++ remains the temporary pillar side-effect executor.
pub fn plan_pbft_finalization_pillar_preflight(
    fact: PbftFinalizationPillarPreflightFact,
) -> PbftFinalizationPillarPreflightPlan {
    if fact.block_in_chain {
        return PbftFinalizationPillarPreflightPlan {
            pbft_block_hash: fact.pbft_block_hash,
            block_period: fact.block_period,
            pillar_block_hash: fact.pillar_block_hash,
            action: PbftFinalizationPillarPreflightAction::None,
            finalize_pillar_block: false,
            accepted: true,
            status: PbftFinalizationPillarPreflightStatus::BlockAlreadyInChain,
            error_code: String::new(),
        };
    }

    if !fact.pillar_finalization_required || fact.pillar_block_finalized {
        return PbftFinalizationPillarPreflightPlan {
            pbft_block_hash: fact.pbft_block_hash,
            block_period: fact.block_period,
            pillar_block_hash: fact.pillar_block_hash,
            action: PbftFinalizationPillarPreflightAction::None,
            finalize_pillar_block: false,
            accepted: true,
            status: PbftFinalizationPillarPreflightStatus::NotRequired,
            error_code: String::new(),
        };
    }

    if !fact.has_pillar_block_hash || fact.pillar_block_hash.is_zero() {
        return PbftFinalizationPillarPreflightPlan {
            pbft_block_hash: fact.pbft_block_hash,
            block_period: fact.block_period,
            pillar_block_hash: fact.pillar_block_hash,
            action: PbftFinalizationPillarPreflightAction::FinalizePillarBlock,
            finalize_pillar_block: true,
            accepted: false,
            status: PbftFinalizationPillarPreflightStatus::MissingPillarBlockHash,
            error_code: "PBFT_FINALIZE_PILLAR_PREFLIGHT_MISSING_HASH".to_string(),
        };
    }

    PbftFinalizationPillarPreflightPlan {
        pbft_block_hash: fact.pbft_block_hash,
        block_period: fact.block_period,
        pillar_block_hash: fact.pillar_block_hash,
        action: PbftFinalizationPillarPreflightAction::FinalizePillarBlock,
        finalize_pillar_block: true,
        accepted: true,
        status: PbftFinalizationPillarPreflightStatus::Accepted,
        error_code: String::new(),
    }
}

/// Validates the executor report for a Rust-planned pillar preflight action.
///
/// A successful report is required before the caller may construct the
/// finalization intent from the now-mutated period data. Failed or mismatched
/// reports keep the finalization cursor from advancing into storage planning.
pub fn report_pbft_finalization_pillar_preflight(
    plan: &PbftFinalizationPillarPreflightPlan,
    report: PbftFinalizationPillarPreflightReport,
) -> PbftFinalizationPillarPreflightPlan {
    if !plan.accepted {
        let mut rejected = plan.clone();
        rejected.accepted = false;
        rejected.status = PbftFinalizationPillarPreflightStatus::ContractError;
        if rejected.error_code.is_empty() {
            rejected.error_code = "PBFT_FINALIZE_PILLAR_PREFLIGHT_PLAN_NOT_ACCEPTED".to_string();
        }
        return rejected;
    }

    if report.action != plan.action {
        let mut rejected = plan.clone();
        rejected.accepted = false;
        rejected.status = PbftFinalizationPillarPreflightStatus::ActionMismatch;
        rejected.error_code = "PBFT_FINALIZE_PILLAR_PREFLIGHT_ACTION_MISMATCH".to_string();
        return rejected;
    }

    if !report.success {
        let mut rejected = plan.clone();
        rejected.accepted = false;
        rejected.status = PbftFinalizationPillarPreflightStatus::ActionFailed;
        rejected.error_code = if !report.error_code.is_empty() {
            report.error_code
        } else if plan.finalize_pillar_block {
            "PBFT_FINALIZE_PILLAR_PREFLIGHT_ACTION_FAILED".to_string()
        } else {
            "PBFT_FINALIZE_PILLAR_PREFLIGHT_NOOP_FAILED".to_string()
        };
        return rejected;
    }

    if report.block_period != plan.block_period || report.pbft_block_hash != plan.pbft_block_hash {
        let mut rejected = plan.clone();
        rejected.accepted = false;
        rejected.status = PbftFinalizationPillarPreflightStatus::BlockMismatch;
        rejected.error_code = "PBFT_FINALIZE_PILLAR_PREFLIGHT_BLOCK_MISMATCH".to_string();
        return rejected;
    }

    if plan.finalize_pillar_block && report.pillar_block_hash != plan.pillar_block_hash {
        let mut rejected = plan.clone();
        rejected.accepted = false;
        rejected.status = PbftFinalizationPillarPreflightStatus::PillarBlockMismatch;
        rejected.error_code = "PBFT_FINALIZE_PILLAR_PREFLIGHT_PILLAR_MISMATCH".to_string();
        return rejected;
    }

    if plan.finalize_pillar_block && report.pillar_vote_count == 0 {
        let mut rejected = plan.clone();
        rejected.accepted = false;
        rejected.status = PbftFinalizationPillarPreflightStatus::EmptyPillarVotes;
        rejected.error_code = "PBFT_FINALIZE_PILLAR_PREFLIGHT_EMPTY_VOTES".to_string();
        return rejected;
    }

    let mut accepted = plan.clone();
    accepted.accepted = true;
    accepted.status = PbftFinalizationPillarPreflightStatus::Accepted;
    accepted.error_code.clear();
    accepted
}
