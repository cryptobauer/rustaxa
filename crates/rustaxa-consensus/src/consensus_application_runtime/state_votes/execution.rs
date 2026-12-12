//! Retains one soft vote execution proof for a cert vote in the same round.

use super::*;

#[derive(Default)]
pub(in crate::consensus_application_runtime) struct VoteExecution {
    soft: Option<(u64, CheckedProposalExecution)>,
}

impl VoteExecution {
    pub(in crate::consensus_application_runtime) fn retain_round(
        &mut self,
        period: u64,
        round: u64,
    ) {
        if let Some((saved_round, proof)) = &self.soft
            && (*saved_round != round || proof.period() != period)
        {
            self.soft = None;
        }
    }

    pub(super) fn save(&mut self, vote: PbftVoteType, round: u64, proof: CheckedProposalExecution) {
        if vote == PbftVoteType::Soft {
            self.soft = Some((round, proof));
        }
    }

    pub(super) fn check(
        &mut self,
        vote: PbftVoteType,
        period: u64,
        round: u64,
        block: &[u8],
        execute: impl FnOnce() -> Result<Option<ProposalExecutionCheck>>,
    ) -> Result<Option<ProposalExecutionCheck>> {
        // Consume the proof once. Both vote scopes still check the predecessor,
        // ordered inputs and reward votes against the original execution request.
        if let Some((saved_round, proof)) = self.soft.take()
            && vote == PbftVoteType::Cert
            && saved_round == round
            && proof.matches_candidate(period, block)
        {
            return Ok(Some(ProposalExecutionCheck::Checked(proof)));
        }
        execute()
    }
}

#[cfg(feature = "production_integration_test")]
impl CheckedProposalExecution {
    /// Exercises the soft vote handoff and a retry with a counting execution port.
    pub fn integration_reuse_soft_vote(
        self,
        soft_round: u64,
        cert: bool,
        period: u64,
        round: u64,
        block: &[u8],
    ) -> Result<(Option<Self>, usize)> {
        let vote = if cert {
            PbftVoteType::Cert
        } else {
            PbftVoteType::Next
        };
        let mut slot = VoteExecution::default();
        slot.save(PbftVoteType::Soft, soft_round, self);
        slot.retain_round(period, round);
        let mut calls = 0;
        let mut check = || {
            slot.check(vote, period, round, block, || {
                calls += 1;
                Ok(None)
            })
        };
        let first = check()?;
        ensure!(check()?.is_none(), "PROPOSAL_PROOF_REUSED_ON_RETRY");
        Ok((
            match first {
                Some(ProposalExecutionCheck::Checked(proof)) => Some(proof),
                _ => None,
            },
            calls,
        ))
    }
}
