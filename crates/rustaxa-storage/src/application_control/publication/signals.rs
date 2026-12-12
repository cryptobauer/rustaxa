//! Collects publication phase timings for reporting after the exclusive scope ends.

use rustaxa_types::validator_signals::rpc::{
    PUBLICATION_ACTIVE, PUBLICATION_PHASE, PublicationPhase, thread_cpu_ns,
};
use rustaxa_types::validator_signals::{
    Event, capture_enabled, metrics_enabled, monotonic_ns, record,
};
use std::time::Instant;

struct Phase {
    phase: PublicationPhase,
    started: Instant,
    cpu_started: Option<u64>,
}

struct PhaseResult {
    phase: PublicationPhase,
    started: Instant,
    ended: Instant,
    cpu_ns: Option<u64>,
    completed: bool,
}

/// Stores exclusive phase observations until the application releases its publication scope.
#[doc(hidden)]
pub struct PublicationSignals {
    acquisition_id: u64,
    period: u64,
    current: Option<Phase>,
    phases: [Option<PhaseResult>; 5],
    enabled: bool,
    durable: bool,
}

impl PublicationSignals {
    pub fn new() -> Self {
        Self {
            acquisition_id: 0,
            period: 0,
            current: None,
            phases: Default::default(),
            enabled: metrics_enabled() || capture_enabled(),
            durable: false,
        }
    }

    pub fn bind(&mut self, acquisition_id: u64, period: u64) {
        self.acquisition_id = acquisition_id;
        self.period = period;
    }

    pub fn start(&mut self, phase: PublicationPhase) {
        if self.enabled {
            debug_assert!(self.current.is_none());
            PUBLICATION_ACTIVE.increase(phase as usize, 1);
            self.current = Some(Phase {
                phase,
                started: Instant::now(),
                cpu_started: capture_enabled().then(thread_cpu_ns).flatten(),
            });
        }
    }

    pub(super) fn mark_durable(&mut self) {
        self.durable = true;
    }

    pub fn is_durable(&self) -> bool {
        self.durable
    }

    pub fn complete(&mut self) {
        self.end(true);
    }

    fn end(&mut self, completed: bool) {
        if let Some(phase) = self.current.take() {
            PUBLICATION_ACTIVE.decrease(phase.phase as usize, 1);
            self.phases[phase.phase as usize] = Some(PhaseResult {
                phase: phase.phase,
                started: phase.started,
                ended: Instant::now(),
                cpu_ns: phase
                    .cpu_started
                    .and_then(|started| Some(thread_cpu_ns()?.saturating_sub(started))),
                completed,
            });
        }
    }
}

impl Default for PublicationSignals {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for PublicationSignals {
    fn drop(&mut self) {
        self.end(false);
        for result in self.phases.iter().flatten() {
            let index = result.phase as usize;
            PUBLICATION_PHASE.observe(
                index * 2 + usize::from(!result.completed),
                result.ended.duration_since(result.started),
            );
            record(|| {
                let event = Event::new("publication", "phase")
                    .label("phase", result.phase.name())
                    .label(
                        "outcome",
                        if result.completed {
                            "completed"
                        } else {
                            "failed"
                        },
                    )
                    .number("acquisition_id", self.acquisition_id)
                    .number("period", self.period)
                    .number(
                        "completed_prefix",
                        (index + usize::from(result.completed)) as u64,
                    )
                    .number("start_ns", monotonic_ns(result.started))
                    .number("end_ns", monotonic_ns(result.ended));
                match result.cpu_ns {
                    Some(cpu_ns) => event.number("thread_cpu_ns", cpu_ns),
                    None => event,
                }
            });
        }
    }
}
