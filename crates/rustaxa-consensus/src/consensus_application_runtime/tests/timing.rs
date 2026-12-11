use super::*;

#[test]
fn period_advance_resets_round_epoch_for_lambda_sleep_plan() {
    let mut timing = ConsensusTimingOrigins::new(100);
    timing.observe(1, 1, 100);
    assert_eq!(timing.round_elapsed_ms(400), 300);

    timing.observe(2, 1, 450);
    assert_eq!(timing.period_elapsed_ms(450), 0);
    assert_eq!(timing.round_elapsed_ms(450), 0);

    let plan = plan_pbft_manager_sleep_until_next_step(PbftManagerSleepFact {
        next_step_time_ms: 500,
        round_elapsed_ms: i64::try_from(timing.round_elapsed_ms(450)).unwrap(),
        step: 2,
    });
    assert!(plan.accepted);
    assert!(plan.should_sleep);
    assert_eq!(plan.sleep_ms, 500);
}

struct StateClock<'a> {
    service: &'a PbftService,
    now_ms: AtomicU64,
    deadline_ms: u64,
    stop_state: PbftManagerRuntimeStateCode,
}

impl ConsensusProcessPort for StateClock<'_> {
    fn now_millis(&self) -> u64 {
        self.now_ms.load(Ordering::Relaxed)
    }

    fn unix_time_seconds(&self) -> u64 {
        1
    }

    fn stop_requested(&self, _: u64) -> bool {
        self.service.manager_snapshot().state == self.stop_state
    }

    fn wait(&self, request: &ConsensusWaitRequest) -> Result<ConsensusWaitReport> {
        if self.stop_requested(request.effect_id.generation) {
            return Ok(ConsensusWaitReport {
                effect_id: request.effect_id,
                outcome: ConsensusWaitOutcome::Stopped,
            });
        }
        ensure!(
            request.delay_ms > 0 && self.now_millis() <= self.deadline_ms,
            "PBFT state did not advance by the deadline"
        );
        self.now_ms.fetch_add(request.delay_ms, Ordering::Relaxed);
        Ok(ConsensusWaitReport {
            effect_id: request.effect_id,
            outcome: ConsensusWaitOutcome::Elapsed,
        })
    }
}

impl ConsensusExecutionPort for StateClock<'_> {
    fn load_pillar_anchor_state(
        &self,
        _: &PillarAnchorStateRequest,
    ) -> Result<PillarAnchorStateReport> {
        bail!("unexpected pillar lookup during the timing test")
    }
}

impl ConsensusApplicationRuntime {
    pub(crate) fn check_certify_deadline_for_test(
        services: ConsensusRuntimeServices<'_>,
        deadline_ms: u64,
    ) -> Result<()> {
        Self::check_state_deadline_for_test(
            services,
            deadline_ms,
            PbftManagerRuntimeStateCode::Finish,
        )
    }

    pub(crate) fn check_filter_deadline_for_test(
        services: ConsensusRuntimeServices<'_>,
        deadline_ms: u64,
    ) -> Result<()> {
        Self::check_state_deadline_for_test(
            services,
            deadline_ms,
            PbftManagerRuntimeStateCode::Certify,
        )
    }

    fn check_state_deadline_for_test(
        services: ConsensusRuntimeServices<'_>,
        deadline_ms: u64,
        stop_state: PbftManagerRuntimeStateCode,
    ) -> Result<()> {
        let runtime = Self::new(vec![identity()], 100)?;
        let pbft = services.pbft;
        let clock = StateClock {
            service: pbft,
            now_ms: AtomicU64::new(0),
            deadline_ms,
            stop_state,
        };
        runtime.run(
            services,
            &clock,
            &FakeSigner { succeed: false },
            &FakeTransport {
                succeed: true,
                stale: false,
            },
            &clock,
            &RecordingObserver {
                requests: Mutex::new(Vec::new()),
                fail: false,
                stale: false,
            },
        )?;
        assert_eq!(
            clock.now_millis(),
            deadline_ms,
            "state advanced before its scheduled time"
        );
        assert_eq!(pbft.manager_snapshot().next_step_time_ms, deadline_ms);
        Ok(())
    }
}
