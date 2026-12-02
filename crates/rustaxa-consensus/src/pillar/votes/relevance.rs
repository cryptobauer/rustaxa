//! Decide whether a pillar vote is relevant to the current chain.

use super::*;

/// Evaluates whether one pillar vote is relevant for current pillar state.
///
/// The planner follows the existing C++-anchored semantics:
/// - A known vote is always irrelevant.
/// - When no current pillar block exists, only `first_pillar_block_period + 1`
///   can still be relevant.
/// - With a current block, period `current + 1` is relevant only with matching
///   pillar hash; `current + pillar_interval + 1` is the forward-period path
///   with no hash check.
pub fn plan_pillar_vote_relevance(
    fact: PillarVoteRelevanceFact,
) -> Result<PillarVoteRelevancePlan> {
    if fact.vote_already_known {
        return Ok(PillarVoteRelevancePlan {
            status: PillarVoteRelevanceStatus::VoteAlreadyKnown,
            is_relevant: false,
        });
    }

    ensure!(
        fact.pillar_blocks_interval > 0,
        "pillar blocks interval must be greater than zero"
    );

    let has_current_period = fact.current_pillar_block_period.is_some();
    let has_current_hash = fact.current_pillar_block_hash.is_some();
    ensure!(
        has_current_period == has_current_hash,
        "current pillar block period/hash options must be provided together"
    );

    let status = match (
        fact.current_pillar_block_period,
        fact.current_pillar_block_hash,
    ) {
        (None, None) => {
            let first_plus_one =
                fact.first_pillar_block_period
                    .checked_add(1)
                    .ok_or_else(|| {
                        anyhow!(
                            "first pillar block period overflow while planning relevance: {}",
                            fact.first_pillar_block_period
                        )
                    })?;

            if fact.vote_period == first_plus_one {
                PillarVoteRelevanceStatus::Relevant
            } else {
                PillarVoteRelevanceStatus::MissingCurrentPillarBlock
            }
        }
        (Some(current_period), Some(current_hash)) => {
            let next_period = current_period.checked_add(1).ok_or_else(|| {
                anyhow!("current pillar block period overflow: {}", current_period)
            })?;
            let future_period = current_period
                .checked_add(fact.pillar_blocks_interval)
                .and_then(|p| p.checked_add(1))
                .ok_or_else(|| {
                    anyhow!(
                        "pillar block interval overflow: period {} + {} + 1",
                        current_period,
                        fact.pillar_blocks_interval,
                    )
                })?;

            if fact.vote_period == next_period {
                if fact.vote_block_hash == current_hash {
                    PillarVoteRelevanceStatus::Relevant
                } else {
                    PillarVoteRelevanceStatus::VoteBlockHashMismatch
                }
            } else if fact.vote_period == future_period {
                PillarVoteRelevanceStatus::Relevant
            } else {
                PillarVoteRelevanceStatus::VotePeriodMismatch
            }
        }
        _ => PillarVoteRelevanceStatus::MissingCurrentPillarBlock,
    };

    Ok(PillarVoteRelevancePlan {
        status,
        is_relevant: matches!(status, PillarVoteRelevanceStatus::Relevant),
    })
}
