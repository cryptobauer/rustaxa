//! Applies native timing decisions before returning the runtime wait outcome.

use super::*;

impl ConsensusApplicationRuntime {
    #[allow(
        clippy::too_many_arguments,
        reason = "Waiting uses independent runtime deadlines and process signals."
    )]
    pub(super) fn wait_for_runtime_action<P: ConsensusProcessPort>(
        &self,
        action: PbftManagerRuntimeAction,
        generation: u64,
        requested_sleep_ms: u64,
        timing: ConsensusTimingOrigins,
        now_ms: u64,
        action_generation: Option<u64>,
        action_scope: &mut Option<ApplicationOperationScope<'_>>,
        pbft: &PbftService,
        process: &P,
    ) -> Result<RuntimeWaitOutcome> {
        match action {
            PbftManagerRuntimeAction::SleepIneligiblePollingInterval => {
                drop(action_scope.take());
                self.wait_for(generation, requested_sleep_ms, process, action_generation)
            }
            PbftManagerRuntimeAction::SleepUntilNextStep => {
                let elapsed_ms = timing.round_elapsed_ms(now_ms);
                let elapsed_ms = i64::try_from(elapsed_ms)
                    .map_err(|_| anyhow::anyhow!("CONSENSUS_RUNTIME_ROUND_ELAPSED_OVERFLOW"))?;
                let plan = {
                    let _operation = self.composition.mutation()?;
                    pbft.plan_runtime_sleep_until_next_step(elapsed_ms)
                };
                ensure!(
                    plan.accepted,
                    "CONSENSUS_RUNTIME_SLEEP_PLAN_REJECTED: {}",
                    plan.error_code
                );
                drop(action_scope.take());
                if plan.should_sleep {
                    self.wait_for(generation, plan.sleep_ms, process, action_generation)
                } else {
                    Ok(RuntimeWaitOutcome::Elapsed(action_generation))
                }
            }
            PbftManagerRuntimeAction::DelayCertifyPoll
            | PbftManagerRuntimeAction::DelayFinishPoll => {
                let outcome = if action == PbftManagerRuntimeAction::DelayCertifyPoll {
                    {
                        let _operation = self.composition.mutation()?;
                        pbft.delay_certify_poll()
                    }?
                } else {
                    {
                        let _operation = self.composition.mutation()?;
                        pbft.delay_finish_poll()
                    }?
                };
                ensure!(
                    outcome.status == PbftLifecycleActionStatus::Applied,
                    "CONSENSUS_RUNTIME_DELAY_REJECTED: {}",
                    outcome.error_code
                );
                drop(action_scope.take());
                self.wait_for(
                    generation,
                    self.polling_interval_ms,
                    process,
                    action_generation,
                )
            }
            _ => unreachable!("only timing actions use this helper"),
        }
    }
}
