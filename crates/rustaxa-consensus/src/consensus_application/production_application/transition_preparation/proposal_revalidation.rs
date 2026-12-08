//! Checks prepared proposal inputs against the current predecessor.

use super::*;

impl ApplicationScopeSource {
    pub(crate) fn check_proposal_vote(
        &self,
        proof: &CheckedProposalExecution,
        scope: &ApplicationOperationScope<'_>,
        block_rlp: &[u8],
        period: u64,
        admission: bool,
        services: &crate::consensus_application_runtime::ConsensusRuntimeServices<'_>,
    ) -> Result<bool> {
        let request = proof.execution.request();
        let facts = request.context().facts();
        ensure!(
            Arc::ptr_eq(&self.identity, &proof.issuer)
                && self.schedule == facts.schedule
                && facts.period.as_u64() == period
                && request.snapshot().block_rlp() == block_rlp,
            "PRODUCTION_PROPOSAL_VOTE_BINDING_MISMATCH"
        );
        let expected_generation = match scope {
            ApplicationOperationScope::Read(action)
                if !admission && std::ptr::eq(action.source, self) && action.guard.is_current() =>
            {
                Some(facts.owner_generation)
            }
            ApplicationOperationScope::Mutation(source, _)
                if admission && std::ptr::eq(*source, self) =>
            {
                facts.owner_generation.checked_add(1)
            }
            _ => {
                proof.observe_revalidation(PreparationOutcome::Unavailable);
                return Ok(false);
            }
        };
        if scope.generation() == expected_generation {
            return Ok(true);
        }

        // A write can advance the storage generation without changing execution inputs.
        // Compare the exact inputs under the current scope before signing or admitting.
        let observation = match scope {
            ApplicationOperationScope::Read(action) => {
                self.concrete_state.observation(&action.guard)?
            }
            ApplicationOperationScope::Mutation(_, action) => {
                self.concrete_state.observation_in_mutation(action)?
            }
            ApplicationOperationScope::Historical => unreachable!(),
        };
        if observation != proof.sources.observation {
            let outcome = if observation.committed != facts.prior {
                PreparationOutcome::PredecessorChanged
            } else {
                PreparationOutcome::InputsChanged
            };
            proof.observe_revalidation(outcome);
            return Ok(false);
        }
        if read_committed_identity(&self.storage)? != facts.prior {
            proof.observe_revalidation(PreparationOutcome::PredecessorChanged);
            return Ok(false);
        }
        if !matches!(
            services.dag.snapshot_pbft_execution_inputs(block_rlp, limits())?,
            PbftInputCapture::Ready(inputs) if inputs == proof.sources.inputs
        ) {
            proof.observe_revalidation(PreparationOutcome::InputsChanged);
            return Ok(false);
        }
        let metadata = PbftBlockMetadata::try_from(SignedPbftBlockRlp::new(block_rlp))?;
        let hashes: Vec<H256> = Rlp::new(block_rlp).at(6)?.as_list()?;
        let selected = services
            .pbft
            .select_reward_vote_payloads(metadata.period, hashes)?;
        if !selected.accepted
            || !selected
                .selected_records
                .iter()
                .map(|record| &record.vote_rlp)
                .eq(request.snapshot().reward_votes())
        {
            proof.observe_revalidation(PreparationOutcome::InputsChanged);
            return Ok(false);
        }
        let current = matches!(
            services.final_chain.capture_native_predecessor(
                facts.period,
                NativePredecessorLimits { max_retained_source_bytes: NATIVE_SOURCE_LIMIT },
            )?,
            NativePredecessorCapture::Ready(native)
                if native.source_digest() == facts.native_prior_digest
        );
        if !current {
            proof.observe_revalidation(PreparationOutcome::PredecessorChanged);
        }
        Ok(current)
    }
}
