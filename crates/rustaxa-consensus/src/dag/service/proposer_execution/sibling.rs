//! Recheck the original proposal after the frontier advances by one level.

use super::*;
use crate::dag::{
    DagProposerPostVdfAttemptInput, DagVerifyPrecheckInput, exceeds_pbft_dag_count,
    plan_dag_proposer_post_vdf_attempt, validate_dag_verify_precheck,
};

impl DagServiceState {
    /// Only the runtime can supply the launch inputs and the worker's verified result.
    pub(crate) fn complete_sibling_proof(
        &mut self,
        id: u64,
        launch: &DagProposerSessionStep,
        proof: Vec<u8>,
        authorization: DagDposAuthorizationFacts,
        params: SortitionParams,
        pressure: DagProposerTransactionObservation,
    ) -> Result<DagProposerSessionStep> {
        let Some(session) = self.proposer_sessions.get(&id) else {
            return Ok(proposer_session_not_started_step());
        };
        let live = self.state.proposer_frontier_facts();
        if !self.has_new_sibling(session, &live)
            || !self.original_inputs_match(session, launch, authorization, params, pressure)?
            || !pressure_allows(session, live)
        {
            return Ok(self.cancel_stale_proposal(id));
        }
        let block = construct_block(self, session)?;
        if !self.valid_sibling_block(session, &block)? {
            return Ok(self.cancel_stale_proposal(id));
        }
        prepare_signing(self, id, proof, Ok(block))
    }

    fn has_new_sibling(
        &self,
        session: &DagProposerSession,
        live: &DagProposerFrontierFacts,
    ) -> bool {
        let old = &session.observation.frontier;
        let level = old.propose_level;
        if level.checked_add(1) != Some(live.propose_level)
            || live.anchor != old.anchor
            || live.non_finalized_block_count <= old.non_finalized_block_count
            || self.state.max_level() != level
        {
            return false;
        }
        let Some(siblings) = self.state.non_finalized_blocks().get(&level) else {
            return false;
        };
        std::iter::once(&live.frontier.pivot)
            .chain(&live.frontier.tips)
            .any(|hash| siblings.contains(hash) && self.state.has_vertex(*hash))
    }

    fn original_inputs_match(
        &self,
        session: &DagProposerSession,
        launch: &DagProposerSessionStep,
        authorization: DagDposAuthorizationFacts,
        params: SortitionParams,
        pressure: DagProposerTransactionObservation,
    ) -> Result<bool> {
        let old = &session.observation;
        let attempt = &session.attempt;
        let period = proposal_period_for_level_from_storage(
            self.storage.as_ref(),
            old.frontier.propose_level,
        )?;
        if !period.found || period.period != old.proposal_period {
            return Ok(false);
        }
        let hash = period_block_hash_from_storage(self.storage.as_ref(), period.period)?;
        if !hash.found && period.period != 0 {
            return Ok(false);
        }
        let binding = if hash.found { hash.hash } else { H256::zero() };
        let checked = prepare_dag_proposer_attempt(domain_attempt_preparation_input(
            &session.begin_input,
            pressure,
            old,
            launch.last_finalized_period,
            authorization,
            attempt.next_last_propose_level,
            attempt.next_retry_count,
        ))?;
        Ok(session.action == DagProposerSessionAction::StartVdf
            && launch.action == DagProposerSessionAction::StartVdf
            && checked.action == DAG_PROPOSER_ACTION_CONTINUE
            && !checked.old_proposal
            && checked.period_block_hash == binding
            && attempt.period_block_hash == binding
            && attempt.anchor == checked.anchor
            && checked.proposal_period == launch.proposal_period
            && checked.proposal_level == launch.proposal_level
            && checked.frontier.pivot == launch.frontier_pivot
            && checked.frontier == attempt.frontier
            && checked.vote_count == launch.vote_count
            && checked.max_vote_count == launch.max_vote_count
            && checked.vrf_input == launch.vrf_input
            && params == launch.sortition_params
            && params == session.sortition_params
            && params.vdf.difficulty_min == session.minimum_vdf_difficulty
            && !launch.vdf_stale
            && !attempt.vdf_stale
            && launch.vdf_difficulty != params.vdf.difficulty_stale
            && launch.vdf_difficulty == attempt.vdf_difficulty
            && launch.vrf_proof == session.vrf_proof
            && launch.vdf_message == session.vdf_message
            && launch.selected_transaction_hashes == session.selected_transaction_hashes
            && launch.vdf_message
                == construct_dag_vdf_message(
                    checked.frontier.pivot,
                    &session.selected_transaction_hashes,
                )
            && attempt.proposal_period == checked.proposal_period
            && attempt.proposal_level == checked.proposal_level
            && attempt.last_finalized_period == checked.last_finalized_period
            && attempt.vote_count == checked.vote_count
            && attempt.max_vote_count == checked.max_vote_count
            && attempt.vrf_input == checked.vrf_input)
    }

    fn valid_sibling_block(
        &self,
        session: &DagProposerSession,
        block: &DagProposerBlockConstructionPlan,
    ) -> Result<bool> {
        let input = &session.begin_input;
        let attempt = &session.attempt;
        let pivot = attempt.frontier.pivot;
        let level = attempt.proposal_level;
        let tips = &block.selected_tips;
        if block.skipped_missing_tips != 0
            || !self
                .validate_pivot_tips(level, pivot, &attempt.frontier.tips)?
                .ok
            || !self.validate_pivot_tips(level, pivot, tips)?.ok
            || !validate_dag_verify_precheck(DagVerifyPrecheckInput {
                block_level: level,
                pivot,
                tips: tips.clone(),
                proposal_period_found: attempt.proposal_period_found,
                proposal_period: attempt.proposal_period,
                dag_expiry_level: self.state.dag_expiry_level(),
            })
            .continue_validation
        {
            return Ok(false);
        }
        let transactions = &session.selected_transactions;
        let Some(weight) = transactions
            .iter()
            .try_fold(0_u64, |sum, tx| sum.checked_add(tx.gas_used))
        else {
            return Ok(false);
        };
        if transactions.is_empty()
            || weight > attempt.proposal_weight_limit
            || !transactions
                .iter()
                .map(|tx| tx.hash)
                .eq(session.selected_transaction_hashes.iter().copied())
            || !transactions
                .iter()
                .map(|tx| tx.gas_used)
                .eq(session.transaction_gas_estimations.iter().copied())
        {
            return Ok(false);
        }
        let mut tip_gas_estimations = Vec::new();
        if exceeds_pbft_dag_count(tips.len() as u64, input.dag_gas_limit, input.pbft_gas_limit) {
            for &hash in tips {
                tip_gas_estimations.push(DagTipGas {
                    found: true,
                    gas_estimation: self.storage.dag().by_hash(hash)?.gas_estimation,
                });
            }
        }
        Ok(validate_dag_verify_gas(DagVerifyGasInput {
            block_gas_estimation: block.block_gas_estimation,
            estimated_transactions_weight: weight,
            dag_gas_limit: input.dag_gas_limit,
            pbft_gas_limit: input.pbft_gas_limit,
            tip_gas_estimations,
        })
        .continue_validation)
    }
}

fn pressure_allows(session: &DagProposerSession, mut live: DagProposerFrontierFacts) -> bool {
    let attempt = &session.attempt;
    let input = &session.begin_input;
    let allows = |frontier| {
        plan_dag_proposer_post_vdf_attempt(DagProposerPostVdfAttemptInput {
            frontier,
            vdf_difficulty: attempt.vdf_difficulty,
            difficulty_min: session.minimum_vdf_difficulty,
            difficulty_stale: session.sortition_params.vdf.difficulty_stale,
            max_non_finalized_dag_blocks: input.max_non_finalized_dag_blocks,
            max_non_finalized_dag_blocks_low_difficulty: input
                .max_non_finalized_dag_blocks_low_difficulty,
            last_propose_level: attempt.next_last_propose_level,
            retry_count: attempt.next_retry_count,
            max_retry_count: input.max_retry_count,
            proposal_period: attempt.proposal_period,
            proposal_weight_limit: attempt.proposal_weight_limit,
            total_transaction_shards: attempt.total_transaction_shards,
            node_transaction_shard: attempt.node_transaction_shard,
            shard_period_interval: attempt.shard_period_interval,
        })
        .action
            == DAG_PROPOSER_ACTION_CONTINUE
    };
    // The pressure exemption depends on whether the pivot is the anchor.
    if !allows(live.clone()) {
        return false;
    }
    live.frontier = attempt.frontier.clone();
    live.propose_level = attempt.proposal_level;
    allows(live)
}
