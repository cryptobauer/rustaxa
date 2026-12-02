//! Select funded submitters and remember submitted double-voting proofs.

use super::*;

impl SlashingProofPlanner {
    /// Creates an empty planner for local slashing proof submission.
    ///
    /// `report_malicious_behaviour` disables proof generation when false.
    /// `magnolia_activation_period` is the first vote-A period eligible for
    /// proof submission; period zero therefore means active from genesis.
    /// Cache limits must be non-zero so duplicate detection has the same
    /// bounded behavior as the legacy manager.
    pub fn new(
        report_malicious_behaviour: bool,
        magnolia_activation_period: u64,
        max_submitted_proofs: usize,
        delete_step: usize,
    ) -> Result<Self> {
        ensure!(
            max_submitted_proofs > 0,
            "slashing proof cache max size must be non-zero"
        );
        ensure!(
            delete_step > 0,
            "slashing proof cache delete step must be non-zero"
        );
        Ok(Self {
            report_malicious_behaviour,
            magnolia_activation_period,
            submitted_proofs: HashSet::new(),
            submitted_order: VecDeque::new(),
            max_submitted_proofs,
            delete_step,
        })
    }

    /// Builds a double-voting proof transaction plan when the proof is new.
    ///
    /// Disabled reporting takes precedence over the vote-A Magnolia boundary,
    /// followed by slot validation, duplicate detection, and submitter choice.
    /// Rejected plans do not mutate the submitted-proof cache; callers must
    /// invoke [`SlashingProofPlanner::mark_submitted`] only after the transaction
    /// was accepted for insertion.
    pub fn plan_double_voting_proof(&self, input: DoubleVotingProofInput) -> DoubleVotingProofPlan {
        if !self.report_malicious_behaviour {
            return DoubleVotingProofPlan::not_submitted(DoubleVotingProofPlanStatus::Disabled);
        }
        if input.vote_a_period < self.magnolia_activation_period {
            return DoubleVotingProofPlan::not_submitted(
                DoubleVotingProofPlanStatus::BeforeMagnoliaActivation,
            );
        }
        if !same_pbft_slot(&input) {
            return DoubleVotingProofPlan::not_submitted(
                DoubleVotingProofPlanStatus::MismatchedVoteCoordinates,
            );
        }

        let proof_hash = double_voting_proof_hash(input.vote_a_hash, input.vote_b_hash);
        if self.submitted_proofs.contains(&proof_hash) {
            return DoubleVotingProofPlan::not_submitted(
                DoubleVotingProofPlanStatus::DuplicateProof,
            );
        }

        let Some(submitter) = input
            .submitters
            .iter()
            .find(|submitter| !submitter.balance.is_zero())
        else {
            return DoubleVotingProofPlan {
                status: DoubleVotingProofPlanStatus::NoFundedSubmitter,
                should_submit: false,
                proof_hash,
                contract_address: SLASHING_CONTRACT,
                value: U256::zero(),
                gas_limit: DOUBLE_VOTING_GAS_LIMIT,
                call_data: Vec::new(),
                wallet_index: 0,
                nonce: U256::zero(),
            };
        };

        DoubleVotingProofPlan {
            status: DoubleVotingProofPlanStatus::Planned,
            should_submit: true,
            proof_hash,
            contract_address: SLASHING_CONTRACT,
            value: U256::zero(),
            gas_limit: DOUBLE_VOTING_GAS_LIMIT,
            call_data: commit_double_voting_proof_call_data(&input.vote_a_rlp, &input.vote_b_rlp),
            wallet_index: submitter.wallet_index,
            nonce: submitter.nonce,
        }
    }

    /// Alias for explicit Rust/bridge semantics naming.
    ///
    /// Returns false when the proof hash already exists in the duplicate cache.
    pub fn mark_double_voting_proof_submission(&mut self, proof_hash: H256) -> bool {
        self.mark_submitted(proof_hash)
    }

    /// Classifies a transaction executor report for a planned double-voting proof.
    ///
    /// Rust owns the submitted-proof duplicate cache. C++ reports only whether
    /// the transaction executor accepted insertion for the planned transaction.
    /// Rejected executor results do not mark the proof submitted, preserving the
    /// ability to retry.
    pub fn report_double_voting_proof_submission(
        &mut self,
        proof_hash: H256,
        transaction_inserted: bool,
    ) -> DoubleVotingProofSubmissionPlan {
        if !transaction_inserted {
            return DoubleVotingProofSubmissionPlan {
                status: DoubleVotingProofSubmissionStatus::RejectedByExecutor,
                submitted: false,
                mark_inserted: false,
            };
        }
        let mark_inserted = self.mark_submitted(proof_hash);
        DoubleVotingProofSubmissionPlan {
            status: if mark_inserted {
                DoubleVotingProofSubmissionStatus::Accepted
            } else {
                DoubleVotingProofSubmissionStatus::DuplicateProof
            },
            submitted: mark_inserted,
            mark_inserted,
        }
    }

    /// Marks a proof hash as submitted and updates the bounded duplicate cache.
    ///
    /// Returns false when the proof was already known. On insertion overflow,
    /// the oldest `delete_step` entries are evicted, matching legacy cache
    /// behavior.
    pub fn mark_submitted(&mut self, proof_hash: H256) -> bool {
        if !self.submitted_proofs.insert(proof_hash) {
            return false;
        }
        self.submitted_order.push_back(proof_hash);
        if self.submitted_proofs.len() > self.max_submitted_proofs {
            for _ in 0..self.delete_step {
                let Some(expired) = self.submitted_order.pop_front() else {
                    break;
                };
                self.submitted_proofs.remove(&expired);
            }
        }
        true
    }
}
