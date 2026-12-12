//! Computes changes in eligible vote counts, checks pillar block linkage and plans
//! finalization. The storage helpers persist the encoded rows used at startup.

mod storage;
pub use storage::{
    load_current_pillar_block_data_storage, load_latest_pillar_block_storage,
    load_own_pillar_block_vote_storage, load_pillar_period_data_storage,
    save_current_pillar_block_data_storage, save_finalized_pillar_block_storage,
    save_own_pillar_block_vote_storage,
};
mod anchor;
pub use anchor::{
    PillarCurrentAnchor, PillarCurrentAnchorDecisionPlan, PillarCurrentAnchorDecisionRequest,
    PillarCurrentAnchorDecisionStatus, plan_pillar_consensus_threshold,
    plan_pillar_current_anchor_decision,
};

use anyhow::{Context, Result, ensure};
use ethereum_types::{H160, H256};
use rustaxa_storage::Storage;
use std::collections::BTreeMap;

/// Eligible vote count at the DPoS period used for this pillar block.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PillarValidatorVoteCount {
    pub address: H160,
    pub vote_count: u64,
}

/// The signed change must fit the 32-bit pillar block field.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PillarValidatorVoteCountChange {
    pub address: H160,
    pub vote_count_change: i32,
}

/// With an empty prior snapshot, emits every current count in input order. Otherwise, emits
/// additions, removals and changed counts in address order. Rejects changes outside the
/// signed 32-bit range.
pub fn plan_pillar_vote_count_changes(
    current_vote_counts: &[PillarValidatorVoteCount],
    previous_vote_counts: &[PillarValidatorVoteCount],
) -> Result<Vec<PillarValidatorVoteCountChange>> {
    if previous_vote_counts.is_empty() {
        return current_vote_counts
            .iter()
            .map(|vote_count| {
                Ok(PillarValidatorVoteCountChange {
                    address: vote_count.address,
                    vote_count_change: u64_to_i32(vote_count.vote_count)?,
                })
            })
            .collect();
    }

    let current_by_address = vote_counts_by_address(current_vote_counts);
    let mut previous_by_address = vote_counts_by_address(previous_vote_counts);
    let mut changes = BTreeMap::<H160, i128>::new();

    for current in current_by_address.values() {
        match previous_by_address.remove(&current.address) {
            Some(previous) => {
                let delta = i128::from(current.vote_count) - i128::from(previous.vote_count);
                if delta != 0 {
                    changes.insert(current.address, delta);
                }
            }
            None => {
                changes.insert(current.address, i128::from(current.vote_count));
            }
        }
    }

    for (address, previous) in previous_by_address {
        changes.insert(address, -i128::from(previous.vote_count));
    }

    changes
        .into_iter()
        .map(|(address, delta)| {
            Ok(PillarValidatorVoteCountChange {
                address,
                vote_count_change: i128_to_i32(delta)?,
            })
        })
        .collect()
}

/// Linkage distinguishes the first pillar block from a block with a verified predecessor.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PillarBlockLinkageStatus {
    Valid,
    FirstPillarBlock,
    MissingLastFinalizedBlock,
    PeriodMismatch,
    PreviousHashMismatch,
    IntervalOverflow,
}

impl PillarBlockLinkageStatus {
    pub fn as_u8(self) -> u8 {
        match self {
            Self::Valid => 0,
            Self::FirstPillarBlock => 1,
            Self::MissingLastFinalizedBlock => 2,
            Self::PeriodMismatch => 3,
            Self::PreviousHashMismatch => 4,
            Self::IntervalOverflow => 5,
        }
    }
}

/// Linkage facts for validating one proposed pillar block.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PillarBlockLinkageFact {
    pub pillar_block_period: u64,
    pub pillar_block_previous_hash: H256,
    pub first_pillar_block_period: u64,
    pub pillar_blocks_interval: u64,
    pub last_finalized_period: Option<u64>,
    pub last_finalized_hash: Option<H256>,
}

/// Result of validating pillar-block parent linkage.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PillarBlockLinkagePlan {
    pub status: PillarBlockLinkageStatus,
    pub valid: bool,
    pub expected_previous_period: u64,
}

/// Typed facts needed to plan the materialized shell of a new pillar block.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PillarBlockCreationFact {
    pub pillar_block_period: u64,
    pub state_root: H256,
    pub bridge_root: H256,
    pub bridge_epoch: H256,
    pub first_pillar_block_period: u64,
    pub pillar_blocks_interval: u64,
    pub last_finalized_period: Option<u64>,
    pub last_finalized_hash: Option<H256>,
}

/// Block fields for a candidate that passed the linkage check.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PillarBlockCreationPlan {
    pub status: PillarBlockLinkageStatus,
    pub valid: bool,
    pub expected_previous_period: u64,
    pub previous_pillar_block_hash: H256,
    pub state_root: H256,
    pub bridge_root: H256,
    pub bridge_epoch: H256,
}

/// Determines whether the caller can proceed or needs more votes.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PillarBlockFinalizationStatus {
    Ready,
    MissingCurrentBlock,
    CurrentBlockHashMismatch,
    MissingVotes,
    AlreadyFinalized,
}

impl PillarBlockFinalizationStatus {
    pub fn as_u8(self) -> u8 {
        match self {
            Self::Ready => 0,
            Self::MissingCurrentBlock => 1,
            Self::CurrentBlockHashMismatch => 2,
            Self::MissingVotes => 3,
            Self::AlreadyFinalized => 4,
        }
    }
}

/// The vote totals refer to the requested pillar block hash at `current_period + 1`.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PillarBlockFinalizationFact {
    pub requested_pillar_block_hash: H256,
    pub has_current_pillar_block: bool,
    pub current_period: u64,
    pub current_hash: H256,
    pub threshold_met: bool,
    pub block_weight: u64,
    pub selected_weight: u64,
    pub selected_vote_count: u64,
    pub has_last_finalized_pillar_block: bool,
    pub last_finalized_hash: H256,
}

/// Distinguishes the votes to return from the storage, network and notification work for
/// the caller.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PillarBlockFinalizationPlan {
    pub status: PillarBlockFinalizationStatus,
    pub return_votes: bool,
    pub should_request_votes: bool,
    /// Vote period selected for the missing-votes network effect.
    ///
    /// `None` suppresses the effect, including when `current_period + 1`
    /// overflows.
    pub request_votes_period: Option<u64>,
    pub should_persist: bool,
    pub should_emit: bool,
    pub current_period: u64,
    pub block_weight: u64,
    pub selected_weight: u64,
    pub selected_vote_count: u64,
}

/// Validates pillar-block period and parent-hash linkage.
///
/// Behavior mirrors the legacy manager:
/// - The first configured pillar block is always valid.
/// - Other blocks require a last finalized pillar block at
///   `period - pillar_blocks_interval` and a matching previous hash.
pub fn plan_pillar_block_linkage(fact: PillarBlockLinkageFact) -> Result<PillarBlockLinkagePlan> {
    ensure!(
        fact.pillar_blocks_interval > 0,
        "pillar blocks interval must be greater than zero"
    );
    ensure!(
        fact.last_finalized_period.is_some() == fact.last_finalized_hash.is_some(),
        "last finalized period/hash options must be provided together"
    );

    if fact.pillar_block_period == fact.first_pillar_block_period {
        return Ok(PillarBlockLinkagePlan {
            status: PillarBlockLinkageStatus::FirstPillarBlock,
            valid: true,
            expected_previous_period: 0,
        });
    }

    let Some(last_period) = fact.last_finalized_period else {
        return Ok(PillarBlockLinkagePlan {
            status: PillarBlockLinkageStatus::MissingLastFinalizedBlock,
            valid: false,
            expected_previous_period: 0,
        });
    };
    let Some(last_hash) = fact.last_finalized_hash else {
        return Ok(PillarBlockLinkagePlan {
            status: PillarBlockLinkageStatus::MissingLastFinalizedBlock,
            valid: false,
            expected_previous_period: last_period,
        });
    };

    let Some(expected_period) = last_period.checked_add(fact.pillar_blocks_interval) else {
        return Ok(PillarBlockLinkagePlan {
            status: PillarBlockLinkageStatus::IntervalOverflow,
            valid: false,
            expected_previous_period: last_period,
        });
    };

    if fact.pillar_block_period != expected_period {
        return Ok(PillarBlockLinkagePlan {
            status: PillarBlockLinkageStatus::PeriodMismatch,
            valid: false,
            expected_previous_period: expected_period,
        });
    }

    if fact.pillar_block_previous_hash != last_hash {
        return Ok(PillarBlockLinkagePlan {
            status: PillarBlockLinkageStatus::PreviousHashMismatch,
            valid: false,
            expected_previous_period: expected_period,
        });
    }

    Ok(PillarBlockLinkagePlan {
        status: PillarBlockLinkageStatus::Valid,
        valid: true,
        expected_previous_period: expected_period,
    })
}

/// Checks current block identity before prior finalization. A finalized block needs no new
/// votes or writes. Otherwise, a missing threshold can request votes for the next period if
/// that period fits in `u64`.
pub fn plan_pillar_block_finalization(
    fact: PillarBlockFinalizationFact,
) -> PillarBlockFinalizationPlan {
    if !fact.has_current_pillar_block {
        return PillarBlockFinalizationPlan {
            status: PillarBlockFinalizationStatus::MissingCurrentBlock,
            return_votes: false,
            should_request_votes: false,
            request_votes_period: None,
            should_persist: false,
            should_emit: false,
            current_period: fact.current_period,
            block_weight: fact.block_weight,
            selected_weight: fact.selected_weight,
            selected_vote_count: fact.selected_vote_count,
        };
    }

    if fact.current_hash != fact.requested_pillar_block_hash {
        return PillarBlockFinalizationPlan {
            status: PillarBlockFinalizationStatus::CurrentBlockHashMismatch,
            return_votes: false,
            should_request_votes: false,
            request_votes_period: None,
            should_persist: false,
            should_emit: false,
            current_period: fact.current_period,
            block_weight: fact.block_weight,
            selected_weight: fact.selected_weight,
            selected_vote_count: fact.selected_vote_count,
        };
    }

    if fact.has_last_finalized_pillar_block
        && fact.last_finalized_hash == fact.requested_pillar_block_hash
    {
        return PillarBlockFinalizationPlan {
            status: PillarBlockFinalizationStatus::AlreadyFinalized,
            return_votes: true,
            should_request_votes: false,
            request_votes_period: None,
            should_persist: false,
            should_emit: false,
            current_period: fact.current_period,
            block_weight: fact.block_weight,
            selected_weight: fact.selected_weight,
            selected_vote_count: fact.selected_vote_count,
        };
    }

    if !fact.threshold_met || fact.selected_vote_count == 0 {
        let request_votes_period = fact.current_period.checked_add(1);
        return PillarBlockFinalizationPlan {
            status: PillarBlockFinalizationStatus::MissingVotes,
            return_votes: false,
            should_request_votes: request_votes_period.is_some(),
            request_votes_period,
            should_persist: false,
            should_emit: false,
            current_period: fact.current_period,
            block_weight: fact.block_weight,
            selected_weight: fact.selected_weight,
            selected_vote_count: fact.selected_vote_count,
        };
    }

    PillarBlockFinalizationPlan {
        status: PillarBlockFinalizationStatus::Ready,
        return_votes: true,
        should_request_votes: false,
        request_votes_period: None,
        should_persist: true,
        should_emit: true,
        current_period: fact.current_period,
        block_weight: fact.block_weight,
        selected_weight: fact.selected_weight,
        selected_vote_count: fact.selected_vote_count,
    }
}

/// Checks the candidate period against the last finalized pillar block before selecting the
/// parent hash, state root, bridge root and epoch.
pub fn plan_pillar_block_creation(
    fact: PillarBlockCreationFact,
) -> Result<PillarBlockCreationPlan> {
    ensure!(
        fact.last_finalized_period.is_some() == fact.last_finalized_hash.is_some(),
        "last finalized period/hash options must be provided together"
    );

    let previous_pillar_block_hash = if fact.pillar_block_period == fact.first_pillar_block_period {
        H256::zero()
    } else {
        fact.last_finalized_hash.unwrap_or_else(H256::zero)
    };

    let linkage = plan_pillar_block_linkage(PillarBlockLinkageFact {
        pillar_block_period: fact.pillar_block_period,
        pillar_block_previous_hash: previous_pillar_block_hash,
        first_pillar_block_period: fact.first_pillar_block_period,
        pillar_blocks_interval: fact.pillar_blocks_interval,
        last_finalized_period: fact.last_finalized_period,
        last_finalized_hash: fact.last_finalized_hash,
    })?;

    Ok(PillarBlockCreationPlan {
        status: linkage.status,
        valid: linkage.valid,
        expected_previous_period: linkage.expected_previous_period,
        previous_pillar_block_hash,
        state_root: fact.state_root,
        bridge_root: fact.bridge_root,
        bridge_epoch: fact.bridge_epoch,
    })
}

fn vote_counts_by_address(
    vote_counts: &[PillarValidatorVoteCount],
) -> BTreeMap<H160, PillarValidatorVoteCount> {
    let mut by_address = BTreeMap::new();
    for vote_count in vote_counts {
        by_address.entry(vote_count.address).or_insert(*vote_count);
    }
    by_address
}

fn u64_to_i32(value: u64) -> Result<i32> {
    ensure!(
        value <= i32::MAX as u64,
        "pillar validator vote count change exceeds i32 range: {value}"
    );
    Ok(value as i32)
}

fn i128_to_i32(value: i128) -> Result<i32> {
    ensure!(
        value >= i128::from(i32::MIN) && value <= i128::from(i32::MAX),
        "pillar validator vote count delta exceeds i32 range: {value}"
    );
    Ok(value as i32)
}

#[cfg(test)]
mod tests;
