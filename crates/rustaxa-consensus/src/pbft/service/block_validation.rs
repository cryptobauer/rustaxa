//! Checks candidate blocks against PBFT, FinalChain, and DAG policy.

use super::*;

/// Complete native input for ordinary PBFT block validation composition.
///
/// `fact` carries immutable candidate shape. The remaining fields provide the
/// concrete inputs for the PBFT-chain, FinalChain, reward-vote, pillar, and DAG
/// siblings. Every dependency status and deterministic DAG branch condition is
/// normalized and recomputed on each call. Ordered reward hashes preserve PBFT
/// block order.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftBlockValidationCandidate {
    /// Candidate shape; dependency statuses are ignored and recomputed.
    pub fact: crate::pbft::manager::PbftManagerBlockValidationFact,
    /// Candidate's previous PBFT block hash.
    pub previous_pbft_block_hash: H256,
    /// Candidate's embedded delayed FinalChain hash.
    pub candidate_final_chain_hash: H256,
    /// Expected ordered DAG hash for `prepare_candidate_dag`.
    pub expected_order_hash: H256,
    /// Gas-limit threshold for PBFT divergency weight validation.
    pub pbft_gas_limit: u64,
    /// Candidate reward-vote hashes in canonical PBFT block order.
    pub reward_vote_hashes: Vec<H256>,
    /// Candidate pillar anchor hash when the active rules require one.
    pub pillar_block_hash: Option<H256>,
}

impl PbftService {
    /// Drives ordinary PBFT block validation through every native dependency.
    ///
    /// `candidate` supplies immutable candidate shape, a possible DAG executor
    /// report, and inputs that previously required C++ facade materialization.
    /// Internally owned statuses are discarded and recomputed so callers cannot
    /// bypass a native dependency. The task repeatedly
    /// drives the block-validation planner through PBFT-chain linkage, delayed
    /// FinalChain hash comparison, reward-vote selection, current pillar
    /// anchor validation, and inline DAG preparation. It returns terminal
    /// `Accept`, `Reject`, or `WaitForFinalization` plans.
    ///
    /// No manager guard is acquired or retained: each sibling or FinalChain
    /// call completes before the next stateless planner transition. FinalChain,
    /// verified-vote, pillar readiness, storage, and lock errors propagate;
    /// deterministic missing or mismatching facts remain typed planner results.
    pub fn validate_pbft_block_composed(
        &self,
        final_chain: &FinalChain,
        dag_transaction_service: &DagTransactionService,
        candidate: PbftBlockValidationCandidate,
    ) -> Result<crate::pbft::manager::PbftManagerBlockValidationPlan> {
        self.validate_pbft_block_with_dag_policy(
            final_chain,
            dag_transaction_service,
            candidate,
            true,
        )
    }

    pub(crate) fn qualify_retained_certified_proposal(
        &self,
        final_chain: &FinalChain,
        dag: &DagTransactionService,
        period: u64,
        hash: H256,
        block_rlp: &[u8],
    ) -> Result<bool> {
        let entry = self
            .proposed_block(period, hash)
            .context("PRODUCTION_CERTIFIED_PROPOSAL_MISSING")?;
        ensure!(
            entry.block_rlp == block_rlp,
            "PRODUCTION_CERTIFIED_PROPOSAL_CHANGED"
        );
        let plan = self.validate_retained_proposal(final_chain, dag, &entry)?;
        use crate::pbft::manager::PbftManagerBlockValidationStatus as Status;
        // Reward selection rejects when referenced votes are missing from the local index.
        if matches!(
            plan.status,
            Status::DagOrderMissing | Status::RewardVotesInvalid
        ) {
            return Ok(false);
        }
        ensure!(
            plan.action == crate::pbft::manager::PbftManagerBlockValidationAction::Accept,
            "PRODUCTION_CERTIFIED_PROPOSAL_NOT_QUALIFIED: {}",
            plan.error_code
        );
        Ok(true)
    }

    pub(crate) fn validate_retained_proposal(
        &self,
        final_chain: &FinalChain,
        dag: &DagTransactionService,
        entry: &ProposedBlockEntry,
    ) -> Result<crate::pbft::manager::PbftManagerBlockValidationPlan> {
        let candidate = proposed_block_validation_candidate(
            entry,
            self.value_proposal_admission_request(entry.period, entry.block_hash),
        )?;
        self.validate_pbft_block_with_dag_policy(final_chain, dag, candidate, false)
    }

    pub(crate) fn validate_pbft_block_with_dag_policy(
        &self,
        final_chain: &FinalChain,
        dag_transaction_service: &DagTransactionService,
        candidate: PbftBlockValidationCandidate,
        cache: bool,
    ) -> Result<crate::pbft::manager::PbftManagerBlockValidationPlan> {
        use crate::pbft::manager::PbftManagerBlockValidationFactStatus as FactStatus;

        let PbftBlockValidationCandidate {
            mut fact,
            previous_pbft_block_hash,
            candidate_final_chain_hash,
            expected_order_hash,
            pbft_gas_limit,
            reward_vote_hashes,
            pillar_block_hash,
        } = candidate;
        fact.pbft_chain_status = FactStatus::NotChecked;
        fact.final_chain_hash_status = FactStatus::NotChecked;
        fact.reward_votes_status = FactStatus::NotChecked;
        fact.dag_order_status = FactStatus::NotChecked;
        fact.dag_weight_status = FactStatus::NotChecked;
        fact.pivot_is_null = fact.pivot_hash == H256::zero();
        fact.dag_order_required = true;
        fact.pillar_block_status = if fact.pillar_block_required {
            FactStatus::NotChecked
        } else {
            FactStatus::NotRequired
        };
        let mut session = crate::pbft::manager::create_pbft_manager_block_validation_session(fact);
        let mut plan =
            crate::pbft::manager::next_pbft_manager_block_validation_session(&mut session);
        loop {
            use crate::pbft::manager::{
                PbftManagerBlockValidationAction as Action,
                PbftManagerBlockValidationNextCheck as NextCheck,
            };

            if plan.action != Action::RunCheck {
                return Ok(plan);
            }
            let status = match plan.next_check {
                NextCheck::CheckPbftChain => {
                    if matches!(
                        self.chain()
                            .try_validate_block(session.fact.period, previous_pbft_block_hash,)?,
                        PbftBlockValidation::Valid
                    ) {
                        FactStatus::Valid
                    } else {
                        FactStatus::Invalid
                    }
                }
                NextCheck::ValidateFinalChainHash => {
                    match final_chain.pbft_final_chain_hash(session.fact.period)? {
                        Some(expected) if H256(expected) == candidate_final_chain_hash => {
                            FactStatus::Valid
                        }
                        Some(_) => FactStatus::Invalid,
                        None => FactStatus::Missing,
                    }
                }
                NextCheck::CheckRewardVotes => {
                    if self
                        .select_reward_vote_payloads(
                            session.fact.period,
                            reward_vote_hashes.clone(),
                        )?
                        .accepted
                    {
                        FactStatus::Valid
                    } else {
                        FactStatus::Invalid
                    }
                }
                NextCheck::ValidatePillarBlock => {
                    let decision = self.plan_pillar_current_anchor_decision(
                        PillarCurrentAnchorDecisionRequest::ValidateCandidate {
                            candidate_hash: pillar_block_hash,
                        },
                    )?;
                    if decision.plan.selected {
                        FactStatus::Valid
                    } else {
                        match decision.plan.status {
                            crate::pillar_chain::PillarCurrentAnchorDecisionStatus::MissingCurrentAnchor
                            | crate::pillar_chain::PillarCurrentAnchorDecisionStatus::MissingCandidate => {
                                FactStatus::Missing
                            }
                            _ => FactStatus::Invalid,
                        }
                    }
                }
                NextCheck::CheckDagOrder => {
                    let (dag_order_status, dag_weight_status) = match self.check_candidate_dag(
                        dag_transaction_service,
                        session.fact.period,
                        session.fact.pivot_hash,
                        expected_order_hash,
                        pbft_gas_limit,
                        cache,
                    )? {
                        crate::pbft::manager::PbftCandidateDagPreparationStatus::Valid => {
                            (FactStatus::Valid, FactStatus::Valid)
                        }
                        crate::pbft::manager::PbftCandidateDagPreparationStatus::Missing => {
                            (FactStatus::Missing, FactStatus::NotRequired)
                        }
                        crate::pbft::manager::PbftCandidateDagPreparationStatus::OrderHashInvalid => {
                            (FactStatus::Invalid, FactStatus::NotRequired)
                        }
                        crate::pbft::manager::PbftCandidateDagPreparationStatus::WeightInvalid => {
                            (FactStatus::Valid, FactStatus::Invalid)
                        }
                    };
                    session.fact.dag_order_status = dag_order_status;
                    session.fact.dag_weight_status = dag_weight_status;
                    plan = crate::pbft::manager::next_pbft_manager_block_validation_session(
                        &mut session,
                    );
                    continue;
                }
                NextCheck::ValidateExtraData
                | NextCheck::CheckDagWeight
                | NextCheck::None
                | NextCheck::Unknown => return Ok(plan),
            };
            plan = crate::pbft::manager::report_pbft_manager_block_validation_session_check(
                &mut session,
                status,
            );
        }
    }
}
