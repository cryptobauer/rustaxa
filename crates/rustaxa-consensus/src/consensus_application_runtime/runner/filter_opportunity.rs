//! Uses the terminal ValueProposal wait for one DAG attempt.

use super::super::dag_proposer::FilterOpportunity;
use super::*;
use crate::pbft_manager::{
    PbftManagerRuntimeSnapshot, plan_pbft_manager_runtime_sleep_until_next_step,
};

#[cfg(test)]
mod tests;

fn remaining_wait(snapshot: &PbftManagerRuntimeSnapshot, elapsed_ms: u64) -> Result<u64> {
    let elapsed = i64::try_from(elapsed_ms)
        .map_err(|_| anyhow::anyhow!("CONSENSUS_RUNTIME_ROUND_ELAPSED_OVERFLOW"))?;
    let plan = plan_pbft_manager_runtime_sleep_until_next_step(snapshot, elapsed);
    ensure!(
        plan.accepted,
        "CONSENSUS_RUNTIME_SLEEP_PLAN_REJECTED: {}",
        plan.error_code
    );
    Ok(if plan.should_sleep { plan.sleep_ms } else { 0 })
}

// After a stale wait the replacement Filter session must recheck the
// deadline before another regular DAG attempt can occupy the worker.
pub(super) fn defer(
    interrupted: &mut Option<(u64, u64)>,
    current: &PbftManagerRuntimeSnapshot,
    timing: ConsensusTimingOrigins,
    now: u64,
) -> Result<bool> {
    if *interrupted == Some((current.period, current.round))
        && current.state == PbftManagerRuntimeStateCode::Filter
        && remaining_wait(current, timing.round_elapsed_ms(now))? != 0
    {
        return Ok(true);
    }
    *interrupted = None;
    Ok(false)
}

fn plan_opportunity(
    initial: &PbftManagerRuntimeSnapshot,
    current: &PbftManagerRuntimeSnapshot,
    timing: ConsensusTimingOrigins,
    now_ms: u64,
) -> Result<Option<FilterOpportunity>> {
    if initial.state != PbftManagerRuntimeStateCode::ValueProposal
        || current.state != PbftManagerRuntimeStateCode::Filter
        || (initial.period, initial.round) != (current.period, current.round)
    {
        return Ok(None);
    }
    let slack = remaining_wait(current, timing.round_elapsed_ms(now_ms))?;
    if slack < 1_000 {
        return Ok(None);
    }
    Ok(Some(FilterOpportunity {
        period: current.period,
        round: current.round,
        deadline_ms: current.next_step_time_ms,
        cutoff_ms: now_ms.saturating_add((slack / 2).min(600)),
    }))
}

impl ConsensusApplicationRuntime {
    #[allow(
        clippy::too_many_arguments,
        reason = "The terminal wait shares the tick cursor and the DAG ports."
    )]
    pub(super) fn try_filter_opportunity<P, S, T, E, O>(
        &self,
        generation: u64,
        initial: &PbftManagerRuntimeSnapshot,
        timing: ConsensusTimingOrigins,
        now_ms: u64,
        next_wallet: &mut usize,
        session: &RuntimeSessionGuard<'_>,
        action_scope: &mut Option<ApplicationOperationScope<'_>>,
        services: &ConsensusRuntimeServices<'_>,
        process: &P,
        ports: &FinalizationPorts<'_, S, T, E, O>,
    ) -> Result<Option<RuntimeWaitOutcome>>
    where
        P: ConsensusProcessPort,
        S: ConsensusSigningPort,
        T: ConsensusTransportPort,
        E: ConsensusExecutionPort,
        O: ConsensusObserverPort,
    {
        let pbft = services.pbft;
        if self.dag_proposers.is_empty()
            || initial.state != PbftManagerRuntimeStateCode::ValueProposal
        {
            return Ok(None);
        }
        let Some(limit) = plan_opportunity(initial, &pbft.manager_snapshot(), timing, now_ms)?
        else {
            return Ok(None);
        };
        if pbft.network_service().pbft_sync_status(now_ms)?.active
            || services.dag.transaction_queue_size()? == 0
        {
            return Ok(None);
        }

        // The DAG driver can release the owner during proof waits. The old
        // manager action must never receive a report from the new generation.
        session.discard()?;
        drop(action_scope.take());
        let index = *next_wallet;
        *next_wallet = (index + 1) % self.dag_proposers.len();
        self.drive_dag_proposer(
            generation,
            index as u64,
            self.dag_proposers[index].clone(),
            services,
            process,
            ports,
            Some(limit),
        )?;

        let (now, observed) = {
            let scope = self.composition.callback()?;
            if process.stop_requested(generation) {
                return Ok(Some(RuntimeWaitOutcome::Stopped));
            }
            (process.now_millis(), scope.generation())
        };
        let scope = self.composition.mutation()?;
        let current = pbft.manager_snapshot();
        if !scope.follows(observed)
            || !limit.matches(&current)
            || pbft.network_service().pbft_sync_status(now)?.active
        {
            return Ok(Some(RuntimeWaitOutcome::StaleWork));
        }
        let residual = remaining_wait(&current, timing.round_elapsed_ms(now))?;
        let epoch = scope.generation();
        drop(scope);
        if residual == 0 {
            return Ok(Some(RuntimeWaitOutcome::Elapsed(epoch)));
        }
        self.wait_for(generation, residual, process, epoch)
            .map(Some)
    }
}
