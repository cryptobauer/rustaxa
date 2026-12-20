//! Retains one execution proof for the next vote in the same round.

use super::*;

pub(in crate::consensus_application_runtime) fn observe_execution(
    manager: &crate::pbft_manager::PbftManagerRuntimeSnapshot,
    vote: PbftVoteType,
    block: &[u8],
    check: impl FnOnce(&mut bool) -> Result<Option<ProposalExecutionCheck>>,
) -> Result<Option<ProposalExecutionCheck>> {
    let start = rustaxa_types::validator_signals::capture_enabled().then(std::time::Instant::now);
    let mut port_called = false;
    let result = check(&mut port_called);
    if let Some(start) = start {
        let elapsed = start.elapsed();
        record(|| {
            let outcome = match &result {
                Ok(Some(ProposalExecutionCheck::Checked(_))) => "checked",
                Ok(Some(ProposalExecutionCheck::Invalid)) => "invalid",
                Ok(Some(ProposalExecutionCheck::Unavailable(_))) => "unavailable",
                Ok(None) => "stale",
                Err(_) => "error",
            };
            Event::new("pbft", "execution_check")
                .number("period", manager.period)
                .number("round", manager.round)
                .number("step", manager.step)
                .number("vote", vote as u64)
                .digest("candidate", rustaxa_types::keccak256(block).0)
                .number("port_called", u64::from(port_called))
                .number(
                    "elapsed_us",
                    u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX),
                )
                .label("outcome", outcome)
        });
    }
    result
}

#[derive(Default)]
pub(in crate::consensus_application_runtime) struct VoteExecution {
    pending: Option<(PbftVoteType, u64, CheckedProposalExecution)>,
}

impl VoteExecution {
    pub(in crate::consensus_application_runtime) fn retain_round(
        &mut self,
        period: u64,
        round: u64,
    ) {
        if let Some((_, saved_round, proof)) = &self.pending
            && (*saved_round != round || proof.period() != period)
        {
            self.pending = None;
        }
    }

    pub(in crate::consensus_application_runtime) fn save(
        &mut self,
        vote: PbftVoteType,
        round: u64,
        proof: CheckedProposalExecution,
    ) {
        if matches!(vote, PbftVoteType::Propose | PbftVoteType::Soft) {
            self.pending = Some((vote, round, proof));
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
        if let Some((previous, saved_round, proof)) = self.pending.take()
            && matches!(
                (previous, vote),
                (PbftVoteType::Propose, PbftVoteType::Soft)
                    | (PbftVoteType::Soft, PbftVoteType::Cert | PbftVoteType::Next)
            )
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
    /// Exercises a vote handoff and a retry with a counting execution port.
    pub fn integration_reuse_vote(
        self,
        previous: PbftVoteType,
        saved_round: u64,
        vote: PbftVoteType,
        period: u64,
        round: u64,
        block: &[u8],
    ) -> Result<(Option<Self>, usize)> {
        let mut slot = VoteExecution::default();
        slot.save(previous, saved_round, self);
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
