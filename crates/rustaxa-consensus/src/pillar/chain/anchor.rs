//! Select the current pillar anchor from chain state.

use super::*;

/// Immutable current pillar anchor used by deterministic manager decisions.
///
/// The anchor deliberately contains only the canonical block identity. Vote
/// counts remain persistence/materialization compatibility data and cannot
/// influence the current-anchor rules.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PillarCurrentAnchor {
    /// PBFT period summarized by the current pillar block.
    pub period: u64,
    /// Canonical hash of the current pillar block.
    pub hash: H256,
}

/// One operation requested from the current pillar anchor planner.
///
/// Variants prevent unrelated booleans from being combined into an invalid
/// request. Every operation is side-effect free and consumes the same optional
/// current anchor snapshot.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PillarCurrentAnchorDecisionRequest {
    /// Validates an optional candidate hash against the current anchor.
    ValidateCandidate { candidate_hash: Option<H256> },
    /// Selects the anchor only when it belongs to `pbft_period - 1`.
    SelectPreviousPeriod { pbft_period: u64 },
    /// Selects the anchor when restart post-processing is due.
    RestartPostProcessing {
        pbft_period: u64,
        pillar_blocks_interval: u64,
    },
}

/// Stable result status for a current pillar anchor decision.
///
/// Numeric values are part of the CXX bridge contract and must remain stable.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PillarCurrentAnchorDecisionStatus {
    Selected,
    MissingCurrentAnchor,
    MissingCandidate,
    CandidateHashMismatch,
    PbftPeriodUnderflow,
    CurrentPeriodMismatch,
    InvalidInterval,
    IntervalOverflow,
    RestartNotDue,
}

impl PillarCurrentAnchorDecisionStatus {
    /// Returns the stable CXX status code.
    pub fn as_u8(self) -> u8 {
        match self {
            Self::Selected => 0,
            Self::MissingCurrentAnchor => 1,
            Self::MissingCandidate => 2,
            Self::CandidateHashMismatch => 3,
            Self::PbftPeriodUnderflow => 4,
            Self::CurrentPeriodMismatch => 5,
            Self::InvalidInterval => 6,
            Self::IntervalOverflow => 7,
            Self::RestartNotDue => 8,
        }
    }
}

/// Deterministic current pillar anchor selection result.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PillarCurrentAnchorDecisionPlan {
    /// First terminal status reached by the selected operation.
    pub status: PillarCurrentAnchorDecisionStatus,
    /// Whether the current anchor was selected for the requested operation.
    pub selected: bool,
}

/// Computes the strict-majority pillar consensus threshold.
///
/// The formula is `total_vote_count / 2 + 1`. Division occurs before addition,
/// so every `u64` input, including `u64::MAX`, is representable without
/// saturation or wrapping.
pub fn plan_pillar_consensus_threshold(total_vote_count: u64) -> u64 {
    total_vote_count / 2 + 1
}

/// Plans one deterministic operation against the current pillar anchor.
///
/// Missing current state always takes precedence. Candidate validation then
/// distinguishes a missing candidate from a mismatch. Previous-period
/// selection uses checked subtraction, while restart selection rejects a zero
/// interval and uses checked addition before comparing the due period.
pub fn plan_pillar_current_anchor_decision(
    current_anchor: Option<PillarCurrentAnchor>,
    request: PillarCurrentAnchorDecisionRequest,
) -> PillarCurrentAnchorDecisionPlan {
    let Some(current_anchor) = current_anchor else {
        return current_anchor_plan(PillarCurrentAnchorDecisionStatus::MissingCurrentAnchor);
    };

    let status = match request {
        PillarCurrentAnchorDecisionRequest::ValidateCandidate { candidate_hash } => {
            let Some(candidate_hash) = candidate_hash else {
                return current_anchor_plan(PillarCurrentAnchorDecisionStatus::MissingCandidate);
            };
            if candidate_hash == current_anchor.hash {
                PillarCurrentAnchorDecisionStatus::Selected
            } else {
                PillarCurrentAnchorDecisionStatus::CandidateHashMismatch
            }
        }
        PillarCurrentAnchorDecisionRequest::SelectPreviousPeriod { pbft_period } => {
            let Some(expected_period) = pbft_period.checked_sub(1) else {
                return current_anchor_plan(PillarCurrentAnchorDecisionStatus::PbftPeriodUnderflow);
            };
            if current_anchor.period == expected_period {
                PillarCurrentAnchorDecisionStatus::Selected
            } else {
                PillarCurrentAnchorDecisionStatus::CurrentPeriodMismatch
            }
        }
        PillarCurrentAnchorDecisionRequest::RestartPostProcessing {
            pbft_period,
            pillar_blocks_interval,
        } => {
            if pillar_blocks_interval == 0 {
                return current_anchor_plan(PillarCurrentAnchorDecisionStatus::InvalidInterval);
            }
            let Some(due_period) = current_anchor.period.checked_add(pillar_blocks_interval) else {
                return current_anchor_plan(PillarCurrentAnchorDecisionStatus::IntervalOverflow);
            };
            if pbft_period == due_period {
                PillarCurrentAnchorDecisionStatus::Selected
            } else {
                PillarCurrentAnchorDecisionStatus::RestartNotDue
            }
        }
    };

    current_anchor_plan(status)
}

pub(super) fn current_anchor_plan(
    status: PillarCurrentAnchorDecisionStatus,
) -> PillarCurrentAnchorDecisionPlan {
    PillarCurrentAnchorDecisionPlan {
        status,
        selected: status == PillarCurrentAnchorDecisionStatus::Selected,
    }
}
