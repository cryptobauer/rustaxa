//! Plans proposer readiness, VRF difficulty, and DPoS eligibility.

use super::*;

/// Plans one DAG proposal attempt up to the live transaction-packing boundary.
///
/// The planner performs no network work, no transaction materialization, no EVM gas estimation, and no async VDF proof.
/// It does own the deterministic pre-transaction proposal decisions, including pool/period/finalized-height readiness,
/// DPoS/VRF eligibility, local VRF probing for VDF difficulty, non-finalized DAG pressure, stale retry accounting, and
/// the transaction-packing request facts.
#[cfg(test)]
pub(super) fn plan_dag_proposer_attempt(
    input: DagProposerAttemptInput,
) -> Result<DagProposerAttemptPlan> {
    let public_key = vrf::public_key_from_secret(&input.test_vrf_secret)?;
    ensure!(
        public_key == input.wallet_vrf_public_key,
        "Rust DAG proposer VRF secret/public key mismatch"
    );
    let mut prepared = prepare_dag_proposer_attempt(DagProposerAttemptPreparationInput {
        transaction_pool_size: input.transaction_pool_size,
        non_finalized_transaction_count: input.non_finalized_transaction_count,
        max_non_finalized_transactions: input.max_non_finalized_transactions,
        frontier: input.frontier.clone(),
        proposal_period_found: input.proposal_period_found,
        proposal_period: input.proposal_period,
        last_finalized_period: input.last_finalized_period,
        dag_expiry_level_limit: input.dag_expiry_level_limit,
        period_block_hash_found: input.period_block_hash_found,
        period_block_hash: input.period_block_hash,
        wallet_vrf_public_key: input.wallet_vrf_public_key,
        authorization_facts: input.authorization_facts,
        last_propose_level: input.last_propose_level,
        retry_count: input.retry_count,
        proposal_weight_limit: input.proposal_weight_limit,
        total_transaction_shards: input.total_transaction_shards,
        node_transaction_shard: input.node_transaction_shard,
        shard_period_interval: input.shard_period_interval,
    })?;
    if prepared.action != DAG_PROPOSER_ACTION_CONTINUE || prepared.vrf_input.is_empty() {
        return Ok(prepared);
    }
    let proof = vrf::prove(&input.test_vrf_secret, &prepared.vrf_input)?;
    let output = vrf::verify_output(&public_key, &proof, &prepared.vrf_input)?
        .ok_or_else(|| anyhow::anyhow!("Rust DAG proposer VRF proof did not verify"))?;
    prepared = complete_dag_proposer_attempt_vrf(DagProposerAttemptVrfCompletionInput {
        prepared,
        frontier: input.frontier,
        vrf_output: output,
        sortition_params: input.sortition_params,
        max_non_finalized_dag_blocks: input.max_non_finalized_dag_blocks,
        max_non_finalized_dag_blocks_low_difficulty: input
            .max_non_finalized_dag_blocks_low_difficulty,
        last_propose_level: input.last_propose_level,
        retry_count: input.retry_count,
        max_retry_count: input.max_retry_count,
    })?;
    Ok(prepared)
}

/// Performs proposer prechecks and selects the exact host VRF request.
pub fn prepare_dag_proposer_attempt(
    input: DagProposerAttemptPreparationInput,
) -> Result<DagProposerAttemptPlan> {
    let pre_plan = plan_dag_proposer_pre_vdf_attempt(DagProposerPreVdfAttemptInput {
        transaction_pool_size: input.transaction_pool_size,
        non_finalized_transaction_count: input.non_finalized_transaction_count,
        max_non_finalized_transactions: input.max_non_finalized_transactions,
        proposal_period_found: input.proposal_period_found,
        proposal_period: input.proposal_period,
        proposal_level: input.frontier.propose_level,
        last_finalized_period: input.last_finalized_period,
        dag_expiry_level_limit: input.dag_expiry_level_limit,
        wallet_vrf_public_key: input.wallet_vrf_public_key,
        authorization_facts: input.authorization_facts,
    });
    let mut plan = DagProposerAttemptPlan {
        action: pre_plan.action,
        reason_code: pre_plan.reason_code,
        frontier: input.frontier.frontier.clone(),
        anchor: input.frontier.anchor,
        proposal_level: input.frontier.propose_level,
        proposal_period_found: input.proposal_period_found,
        proposal_period: input.proposal_period,
        last_finalized_period: input.last_finalized_period,
        period_block_hash_found: input.period_block_hash_found,
        period_block_hash: input.period_block_hash,
        vrf_input: Vec::new(),
        vote_count: pre_plan.vote_count,
        max_vote_count: pre_plan.max_vote_count,
        vdf_difficulty: 0,
        vdf_stale: false,
        old_proposal: pre_plan.old_proposal,
        update_retry_state: false,
        next_last_propose_level: input.last_propose_level,
        next_retry_count: input.retry_count,
        proposal_weight_limit: input.proposal_weight_limit,
        total_transaction_shards: input.total_transaction_shards,
        node_transaction_shard: input.node_transaction_shard,
        shard_period_interval: input.shard_period_interval,
    };
    if pre_plan.action != DAG_PROPOSER_ACTION_CONTINUE {
        return Ok(plan);
    }
    if !input.period_block_hash_found {
        plan.action = DAG_PROPOSER_ACTION_RETRY_LATER;
        plan.reason_code = DAG_PROPOSER_REASON_MISSING_VDF_INPUT;
        return Ok(plan);
    }

    let vrf_input = construct_dag_vrf_input(input.frontier.propose_level, input.period_block_hash);
    plan.vrf_input = vrf_input;
    Ok(plan)
}

/// Completes one prepared proposer attempt from a verified host VRF output.
pub fn complete_dag_proposer_attempt_vrf(
    input: DagProposerAttemptVrfCompletionInput,
) -> Result<DagProposerAttemptPlan> {
    let mut plan = input.prepared;
    ensure!(
        plan.action == DAG_PROPOSER_ACTION_CONTINUE && !plan.vrf_input.is_empty(),
        "DAG_PROPOSER_VRF_COMPLETION_NOT_PREPARED"
    );
    let normalized_vote_count =
        vdf_sortition::normalize_vote_count(plan.vote_count, plan.max_vote_count)?;
    let threshold = vrf::threshold_from_output(&input.vrf_output, normalized_vote_count);
    let vdf_difficulty = vdf_sortition::calculate_vdf_sortition_difficulty(
        vdf_sortition::VdfSortitionVerifyConfig {
            threshold_upper: input.sortition_params.vrf.threshold_upper,
            difficulty_min: input.sortition_params.vdf.difficulty_min,
            difficulty_max: input.sortition_params.vdf.difficulty_max,
            difficulty_stale: input.sortition_params.vdf.difficulty_stale,
            lambda_bound: input.sortition_params.vdf.lambda_bound,
        },
        threshold,
    )?;

    let post_plan = plan_dag_proposer_post_vdf_attempt(DagProposerPostVdfAttemptInput {
        frontier: input.frontier,
        vdf_difficulty,
        difficulty_min: input.sortition_params.vdf.difficulty_min,
        difficulty_stale: input.sortition_params.vdf.difficulty_stale,
        max_non_finalized_dag_blocks: input.max_non_finalized_dag_blocks,
        max_non_finalized_dag_blocks_low_difficulty: input
            .max_non_finalized_dag_blocks_low_difficulty,
        last_propose_level: input.last_propose_level,
        retry_count: input.retry_count,
        max_retry_count: input.max_retry_count,
        proposal_period: plan.proposal_period,
        proposal_weight_limit: plan.proposal_weight_limit,
        total_transaction_shards: plan.total_transaction_shards,
        node_transaction_shard: plan.node_transaction_shard,
        shard_period_interval: plan.shard_period_interval,
    });
    plan.action = post_plan.action;
    plan.reason_code = post_plan.reason_code;
    plan.vdf_difficulty = vdf_difficulty;
    plan.vdf_stale = post_plan.vdf_stale;
    plan.update_retry_state = post_plan.retry_state_updated;
    plan.next_last_propose_level = post_plan.next_last_propose_level;
    plan.next_retry_count = post_plan.next_retry_count;
    plan.proposal_weight_limit = post_plan.proposal_weight_limit;
    plan.total_transaction_shards = post_plan.total_transaction_shards;
    plan.node_transaction_shard = post_plan.node_transaction_shard;
    plan.shard_period_interval = post_plan.shard_period_interval;
    Ok(plan)
}

/// Plans the DAG proposer attempt up to local VRF/VDF probing.
///
/// Expected unavailable facts are returned as status decisions, not errors. This preserves the proposer loop behavior
/// while moving proposal-period readiness, pool pressure, and DPoS/VRF eligibility ordering into Rust.
pub fn plan_dag_proposer_pre_vdf_attempt(
    input: DagProposerPreVdfAttemptInput,
) -> DagProposerPreVdfAttemptPlan {
    let old_proposal = input
        .proposal_period
        .saturating_add(input.dag_expiry_level_limit)
        < input.last_finalized_period;
    let mut plan = DagProposerPreVdfAttemptPlan {
        action: DAG_PROPOSER_ACTION_SKIP,
        reason_code: DAG_PROPOSER_REASON_OK,
        proposal_period: input.proposal_period,
        proposal_level: input.proposal_level,
        last_finalized_period: input.last_finalized_period,
        old_proposal,
        vote_count: 0,
        max_vote_count: 0,
    };

    if input.transaction_pool_size == 0 {
        plan.reason_code = DAG_PROPOSER_REASON_TRANSACTION_POOL_EMPTY;
        return plan;
    }
    if input.non_finalized_transaction_count > input.max_non_finalized_transactions {
        plan.reason_code = DAG_PROPOSER_REASON_NON_FINALIZED_TRANSACTION_LIMIT;
        return plan;
    }
    if !input.proposal_period_found {
        plan.reason_code = DAG_PROPOSER_REASON_MISSING_PROPOSAL_PERIOD;
        return plan;
    }
    let eligibility =
        plan_dag_proposer_eligibility(input.wallet_vrf_public_key, input.authorization_facts);
    if eligibility.action != DAG_PROPOSER_ACTION_CONTINUE {
        plan.action = eligibility.action;
        plan.reason_code = eligibility.reason_code;
        plan.vote_count = eligibility.vote_count;
        plan.max_vote_count = eligibility.max_vote_count;
        return plan;
    }

    plan.action = DAG_PROPOSER_ACTION_CONTINUE;
    plan.reason_code = DAG_PROPOSER_REASON_OK;
    plan.vote_count = eligibility.vote_count;
    plan.max_vote_count = eligibility.max_vote_count;
    plan
}

/// Plans the DAG proposer attempt after local VRF probing and before transaction packing.
///
/// Rust owns non-finalized DAG pressure and stale-difficulty retry decisions. C++ must apply the returned retry state
/// when `retry_state_updated` is true and may request transaction packing only when `action == CONTINUE`.
pub fn plan_dag_proposer_post_vdf_attempt(
    input: DagProposerPostVdfAttemptInput,
) -> DagProposerPostVdfAttemptPlan {
    let mut plan = DagProposerPostVdfAttemptPlan {
        action: DAG_PROPOSER_ACTION_SKIP,
        reason_code: DAG_PROPOSER_REASON_OK,
        proposal_level: input.frontier.propose_level,
        vdf_stale: input.vdf_difficulty == input.difficulty_stale,
        retry_state_updated: false,
        next_last_propose_level: input.last_propose_level,
        next_retry_count: input.retry_count,
        proposal_period: input.proposal_period,
        proposal_weight_limit: input.proposal_weight_limit,
        total_transaction_shards: input.total_transaction_shards,
        node_transaction_shard: input.node_transaction_shard,
        shard_period_interval: input.shard_period_interval,
    };

    if input.frontier.frontier.pivot != input.frontier.anchor {
        if input.frontier.non_finalized_block_count as u64 > input.max_non_finalized_dag_blocks {
            plan.reason_code = DAG_PROPOSER_REASON_NON_FINALIZED_DAG_LIMIT;
            return plan;
        }
        if input.frontier.non_finalized_min_difficulty < u32::from(input.vdf_difficulty)
            && input.frontier.non_finalized_block_count as u64
                > input.max_non_finalized_dag_blocks_low_difficulty
        {
            plan.reason_code = DAG_PROPOSER_REASON_LOW_DIFFICULTY_DAG_PRESSURE;
            return plan;
        }
    }

    if plan.vdf_stale {
        if input.last_propose_level == input.frontier.propose_level {
            if input.retry_count < input.max_retry_count {
                plan.reason_code = DAG_PROPOSER_REASON_STALE_VDF_RETRY;
                plan.retry_state_updated = true;
                plan.next_retry_count = input.retry_count.saturating_add(1);
                return plan;
            }
        } else {
            plan.reason_code = DAG_PROPOSER_REASON_STALE_VDF_RESET;
            plan.retry_state_updated = true;
            plan.next_last_propose_level = input.frontier.propose_level;
            plan.next_retry_count = 0;
            return plan;
        }
    }

    plan.action = DAG_PROPOSER_ACTION_CONTINUE;
    plan.reason_code = DAG_PROPOSER_REASON_OK;
    plan
}

fn plan_dag_proposer_eligibility(
    wallet_vrf_public_key: [u8; 32],
    authorization_facts: DagDposAuthorizationFacts,
) -> DagProposerEligibilityDecision {
    if !authorization_facts.vrf_key_found {
        return dag_proposer_decision(
            DAG_PROPOSER_ACTION_SKIP,
            DAG_PROPOSER_REASON_MISSING_VRF_KEY,
            0,
            0,
        );
    }
    if authorization_facts.vrf_key != Some(wallet_vrf_public_key) {
        return dag_proposer_decision(
            DAG_PROPOSER_ACTION_SKIP,
            DAG_PROPOSER_REASON_VRF_KEY_MISMATCH,
            0,
            0,
        );
    }
    if authorization_facts.eligibility_status == DAG_VERIFY_DPOS_STATUS_SNAPSHOT_UNAVAILABLE {
        return dag_proposer_decision(
            DAG_PROPOSER_ACTION_RETRY_LATER,
            DAG_PROPOSER_REASON_DPOS_UNAVAILABLE,
            0,
            0,
        );
    }
    if authorization_facts.eligibility_status != DAG_VERIFY_DPOS_STATUS_ELIGIBLE {
        return dag_proposer_decision(
            DAG_PROPOSER_ACTION_SKIP,
            DAG_PROPOSER_REASON_NOT_ELIGIBLE,
            0,
            0,
        );
    }
    if authorization_facts.vdf_sortition_max_vote_count == 0 {
        return dag_proposer_decision(
            DAG_PROPOSER_ACTION_SKIP,
            DAG_PROPOSER_REASON_ZERO_DENOMINATOR,
            authorization_facts.sender_eligible_vote_count,
            0,
        );
    }

    dag_proposer_decision(
        DAG_PROPOSER_ACTION_CONTINUE,
        DAG_PROPOSER_REASON_OK,
        authorization_facts.sender_eligible_vote_count,
        authorization_facts.vdf_sortition_max_vote_count,
    )
}

fn dag_proposer_decision(
    action: u8,
    reason_code: u32,
    vote_count: u64,
    max_vote_count: u64,
) -> DagProposerEligibilityDecision {
    DagProposerEligibilityDecision {
        action,
        reason_code,
        vote_count,
        max_vote_count,
    }
}
