//! Plans PBFT finalization and classifies restart state.

use super::*;

/// Native dynamic-lambda decision composed with its durable prior-lambda fact.
///
/// `plan` contains the deterministic finalization policy decision. The lookup
/// is populated only for an accepted, active dynamic-lambda plan; inactive or
/// rejected plans carry `found = false` and value zero without reading storage.
pub struct PbftFinalizationDynamicLambdaDecision {
    /// Deterministic dynamic-lambda policy result.
    pub plan: PbftDynamicLambdaPlan,
    /// Closest persisted lambda at or before the preceding finalized period.
    pub last_saved_period_lambda: PbftFinalizationPeriodLambdaLookup,
}

/// Finalization intent facts with chain-derived fields supplied by `PbftService`.
///
/// This struct intentionally excludes chain-last hashes/period and legacy head
/// payload bytes; the service derives those values from `PbftChainService` state
/// to avoid C++ duplication of chain-read/write invariants.
#[derive(Debug, Clone)]
pub struct PbftFinalizationIntent {
    /// PBFT candidate block hash.
    pub block_hash: H256,
    /// Candidate PBFT period.
    pub block_period: u64,
    /// Candidate PBFT previous hash.
    pub block_prev_hash: H256,
    /// PBFT block pivot DAG anchor hash.
    pub pivot_dag_anchor_hash: H256,
    /// Candidate carries a finalization-required pillar block.
    pub has_pillar_block: bool,
    /// Candidate pillar block already finalized.
    pub pillar_block_finalized: bool,
    /// C++ precomputed dynamic-lambda path requirement.
    pub request_dynamic_lambda_update: bool,
    /// Number of certified votes supplied for this non-duplicate finalization.
    pub cert_vote_count: u64,
    /// Sample certified-vote block hash.
    pub sample_cert_vote_block_hash: H256,
    /// Sample certified-vote period.
    pub sample_cert_vote_period: u64,
    /// Sample certified-vote round.
    pub sample_cert_vote_round: u64,
    /// Sample certified-vote step.
    pub sample_cert_vote_step: u64,
    /// Candidate block Lambda.
    pub block_lambda: u32,
    /// Whether persisted previous-period lambda was found.
    pub last_saved_period_lambda_found: bool,
    /// Previous period lambda value.
    pub last_saved_period_lambda: u32,
    /// Dynamic-lambda blocks-per-year value.
    pub dynamic_blocks_per_year: u32,
    /// Dynamic-lambda post-adjust round counter.
    pub rounds_count_dynamic_lambda: u32,
    /// Dynamic-lambda post-adjust lambda.
    pub dynamic_lambda: u32,
    /// Genesis-configured blocks-per-year.
    pub dpos_blocks_per_year: u32,
    /// Canonical period-data RLP for this candidate.
    pub period_data_rlp: Vec<u8>,
    /// Ordered finalized DAG block hashes.
    pub ordered_dag_block_hashes: Vec<H256>,
    /// Ordered finalized transaction hashes.
    pub ordered_transaction_hashes: Vec<H256>,
    /// Whether to process a pillar block after period advance.
    pub process_pillar_block_after_advance: bool,
}

impl PbftService {
    /// Plans one finalization dynamic-lambda update with native storage facts.
    ///
    /// The service derives the prior-period lookup from its manager-owned
    /// storage handle. Active accepted plans query the closest persisted lambda
    /// at or before `finalized_period - 1`. Period zero has no predecessor and
    /// returns an empty lookup without reading a period-zero row. Disabled or
    /// rejected plans likewise return an empty lookup. Storage failures are
    /// returned without mutating manager or durable state.
    pub fn plan_finalization_dynamic_lambda(
        &self,
        fact: PbftDynamicLambdaFact,
    ) -> Result<PbftFinalizationDynamicLambdaDecision> {
        let dynamic_lambda_active = fact.dynamic_lambda_active;
        let finalized_period = fact.finalized_period;
        let plan = plan_pbft_dynamic_lambda(fact);
        let last_saved_period_lambda = if dynamic_lambda_active
            && plan.status == PbftFinalizationStatus::Accepted
            && finalized_period > 0
        {
            let manager = self.manager_state();
            load_pbft_finalization_last_period_lambda(
                manager.storage.as_ref(),
                finalized_period.saturating_sub(1),
            )?
        } else {
            PbftFinalizationPeriodLambdaLookup {
                found: false,
                value: 0,
            }
        };
        Ok(PbftFinalizationDynamicLambdaDecision {
            plan,
            last_saved_period_lambda,
        })
    }

    /// Plans one PBFT finalization intent from live chain state.
    ///
    /// Inputs are PBFT candidate facts excluding live-chain-derived fields.
    /// The service samples current chain head state and derives `chain_last_hash`,
    /// `chain_last_period`, and legacy head payload bytes:
    /// - `chain_last_hash` is current chain `last_pbft_block_hash`
    /// - `chain_last_period` is chain size for non-duplicates, or
    ///   `block_period - 1` for already-in-chain candidates
    /// - `pbft_head_payload` is empty for already-in-chain candidates, otherwise
    ///   the legacy projected head payload.
    ///
    /// Lock-poisoned chain state returns `PBFT_CHAIN_SERVICE_LOCK_POISONED`;
    /// otherwise this method is pure and side-effect-free.
    pub fn plan_finalization_intent(
        &self,
        fact: PbftFinalizationIntent,
    ) -> Result<PbftFinalizationPlan> {
        let block_in_chain = self.chain().block_exists(fact.block_hash)?;
        let projected_anchor = !fact.pivot_dag_anchor_hash.is_zero();
        let (chain, pbft_head_payload) = self.chain().finalization_snapshot(
            fact.block_hash,
            (!block_in_chain).then_some(projected_anchor),
        )?;
        let chain_last_period = if block_in_chain {
            fact.block_period.saturating_sub(1)
        } else {
            chain.size
        };

        let domain_fact = PbftFinalizationIntentFact {
            block_hash: fact.block_hash,
            pbft_head_hash: if block_in_chain {
                fact.block_prev_hash
            } else {
                chain.head_hash
            },
            block_period: fact.block_period,
            block_prev_hash: fact.block_prev_hash,
            chain_last_hash: chain.last_pbft_block_hash,
            chain_last_period,
            block_in_chain,
            pivot_dag_anchor_hash: fact.pivot_dag_anchor_hash,
            has_pillar_block: fact.has_pillar_block,
            pillar_block_finalized: fact.pillar_block_finalized,
            request_dynamic_lambda_update: fact.request_dynamic_lambda_update,
            cert_vote_count: fact.cert_vote_count,
            sample_cert_vote_block_hash: fact.sample_cert_vote_block_hash,
            sample_cert_vote_period: fact.sample_cert_vote_period,
            sample_cert_vote_round: fact.sample_cert_vote_round,
            sample_cert_vote_step: fact.sample_cert_vote_step,
            block_lambda: fact.block_lambda,
            last_saved_period_lambda_found: fact.last_saved_period_lambda_found,
            last_saved_period_lambda: fact.last_saved_period_lambda,
            dynamic_blocks_per_year: fact.dynamic_blocks_per_year,
            rounds_count_dynamic_lambda: fact.rounds_count_dynamic_lambda,
            dynamic_lambda: fact.dynamic_lambda,
            dpos_blocks_per_year: fact.dpos_blocks_per_year,
            pbft_head_payload,
            period_data_rlp: fact.period_data_rlp,
            ordered_dag_block_hashes: fact.ordered_dag_block_hashes,
            ordered_transaction_hashes: fact.ordered_transaction_hashes,
            process_pillar_block_after_advance: fact.process_pillar_block_after_advance,
        };

        Ok(plan_pbft_finalization_intent(domain_fact))
    }

    /// Reconstructs the accepted write intent for an already-persisted block so
    /// the finalization executor can resume its idempotent live/EVM tail.
    pub(crate) fn plan_finalization_resume_intent(
        &self,
        fact: PbftFinalizationIntent,
    ) -> Result<PbftFinalizationPlan> {
        ensure!(
            self.chain().block_exists(fact.block_hash)?,
            "PBFT_APPLICATION_FINALIZATION_RESUME_BLOCK_MISSING"
        );
        let pbft_head_payload = self
            .manager_state()
            .storage
            .pbft()
            .head(fact.block_prev_hash)?
            .context("PBFT_APPLICATION_FINALIZATION_RESUME_HEAD_MISSING")?;
        Ok(plan_pbft_finalization_intent(PbftFinalizationIntentFact {
            block_hash: fact.block_hash,
            pbft_head_hash: fact.block_prev_hash,
            block_period: fact.block_period,
            block_prev_hash: fact.block_prev_hash,
            chain_last_hash: fact.block_prev_hash,
            chain_last_period: fact.block_period.saturating_sub(1),
            block_in_chain: false,
            pivot_dag_anchor_hash: fact.pivot_dag_anchor_hash,
            has_pillar_block: fact.has_pillar_block,
            pillar_block_finalized: true,
            request_dynamic_lambda_update: fact.request_dynamic_lambda_update,
            cert_vote_count: fact.cert_vote_count,
            sample_cert_vote_block_hash: fact.sample_cert_vote_block_hash,
            sample_cert_vote_period: fact.sample_cert_vote_period,
            sample_cert_vote_round: fact.sample_cert_vote_round,
            sample_cert_vote_step: fact.sample_cert_vote_step,
            block_lambda: fact.block_lambda,
            last_saved_period_lambda_found: fact.last_saved_period_lambda_found,
            last_saved_period_lambda: fact.last_saved_period_lambda,
            dynamic_blocks_per_year: fact.dynamic_blocks_per_year,
            rounds_count_dynamic_lambda: fact.rounds_count_dynamic_lambda,
            dynamic_lambda: fact.dynamic_lambda,
            dpos_blocks_per_year: fact.dpos_blocks_per_year,
            pbft_head_payload,
            period_data_rlp: fact.period_data_rlp,
            ordered_dag_block_hashes: fact.ordered_dag_block_hashes,
            ordered_transaction_hashes: fact.ordered_transaction_hashes,
            process_pillar_block_after_advance: fact.process_pillar_block_after_advance,
        }))
    }
}
