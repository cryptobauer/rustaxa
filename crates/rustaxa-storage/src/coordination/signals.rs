//! Measures storage access wait times separately from hold times. Nested acquisitions
//! share the outer hold so that its duration is counted once.

use super::StorageCoordinationError;
use rustaxa_types::validator_signals::rpc::{
    GATE_ACTIVE, GATE_HOLD, GATE_WAIT, GateClass, request_id,
};
use rustaxa_types::validator_signals::{
    Event, capture_enabled, metrics_enabled, monotonic_ns, record,
};
use std::cell::Cell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

const CLASS_BITS: u32 = 3;
const SLOW: Duration = Duration::from_millis(1);

fn holder_class(encoded: u64) -> &'static str {
    match encoded & ((1 << CLASS_BITS) - 1) {
        0 if encoded == 0 => "unobserved",
        0 => GateClass::Other.name(),
        1 => GateClass::Submit.name(),
        2 => GateClass::Publication.name(),
        3 => GateClass::FinalizedHead.name(),
        4 => GateClass::HistoricalBlock.name(),
        5 => GateClass::Receipt.name(),
        _ => "unobserved",
    }
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

thread_local! {
    static OTHER_ATTEMPTS: Cell<u8> = const { Cell::new(0) };
}

fn sample_other_attempt() -> bool {
    OTHER_ATTEMPTS.with(|attempts| {
        let count = attempts.get().wrapping_add(1);
        attempts.set(count);
        count.is_multiple_of(16)
    })
}

#[derive(Debug, Default)]
pub(super) struct GateSignals {
    id: OnceLock<u64>,
    active: AtomicU64,
}

impl GateSignals {
    pub(super) fn attempt(&self, class: GateClass) -> Option<GateAttempt<'_>> {
        let capture = capture_enabled();
        if !capture
            && (!metrics_enabled() || (class == GateClass::Other && !sample_other_attempt()))
        {
            return None;
        }
        Some(GateAttempt {
            gate: self,
            class,
            started: Instant::now(),
            trace: capture.then(|| AttemptTrace {
                gate_id: *self.id.get_or_init(next_id),
                id: next_id(),
                active_at_start: self.active.load(Ordering::Acquire),
                request_id: request_id(),
            }),
        })
    }
}

#[derive(Debug)]
struct AttemptTrace {
    gate_id: u64,
    id: u64,
    active_at_start: u64,
    request_id: Option<u64>,
}

#[derive(Debug)]
pub(super) struct GateAttempt<'a> {
    gate: &'a GateSignals,
    class: GateClass,
    started: Instant,
    trace: Option<AttemptTrace>,
}

#[derive(Debug)]
pub(super) struct GateHold<'a> {
    attempt: GateAttempt<'a>,
    acquired: Instant,
    active_at_acquisition: u64,
    period: Cell<u64>,
}

impl<'a> GateAttempt<'a> {
    pub(super) fn acquired(self, acquired: Instant, outer: bool) -> Option<GateHold<'a>> {
        if !outer {
            // The existing outer scope owns the hold.
            return None;
        }
        GATE_ACTIVE.increase(self.class as usize, 1);
        let active_at_acquisition = self.trace.as_ref().map_or(0, |trace| {
            self.gate.active.swap(
                (trace.id << CLASS_BITS) | self.class as u64,
                Ordering::AcqRel,
            )
        });
        Some(GateHold {
            attempt: self,
            acquired,
            active_at_acquisition,
            period: Cell::new(0),
        })
    }

    pub(super) fn failed(self, error: StorageCoordinationError) {
        let ended = Instant::now();
        let (index, outcome) = match error {
            StorageCoordinationError::ReadUnavailable => (1, "unavailable"),
            _ => (2, "error"),
        };
        GATE_WAIT.observe(
            self.class as usize * 3 + index,
            ended.duration_since(self.started),
        );
        if self.trace.is_some() {
            self.record_wait(ended, self.gate.active.load(Ordering::Acquire), outcome);
        }
    }

    fn record_wait(&self, ended: Instant, active_at_end: u64, outcome: &'static str) {
        if let Some(trace) = &self.trace {
            record(|| {
                let event = Event::new("application_gate", "wait")
                    .label("caller", self.class.name())
                    .label("outcome", outcome)
                    .number("gate_id", trace.gate_id)
                    .number("acquisition_id", trace.id)
                    .number("attempt_ns", monotonic_ns(self.started))
                    .number("end_ns", monotonic_ns(ended))
                    .number("holder_at_start", trace.active_at_start >> CLASS_BITS)
                    .number("holder_at_end", active_at_end >> CLASS_BITS)
                    .label("holder_class_at_start", holder_class(trace.active_at_start))
                    .label("holder_class_at_end", holder_class(active_at_end));
                match trace.request_id {
                    Some(id) => event.number("request_id", id),
                    None => event,
                }
            });
        }
    }
}

impl GateHold<'_> {
    pub(super) fn id(&self) -> u64 {
        self.attempt.trace.as_ref().map_or(0, |trace| trace.id)
    }

    pub(super) fn set_period(&self, period: u64) {
        self.period.set(period);
    }

    pub(super) fn before_release(&self) {
        if let Some(trace) = &self.attempt.trace {
            let _ = self.attempt.gate.active.compare_exchange(
                (trace.id << CLASS_BITS) | self.attempt.class as u64,
                0,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
        }
    }

    pub(super) fn released(self) {
        let ended = Instant::now();
        GATE_ACTIVE.decrease(self.attempt.class as usize, 1);
        let elapsed = ended.duration_since(self.acquired);
        GATE_WAIT.observe(
            self.attempt.class as usize * 3,
            self.acquired.duration_since(self.attempt.started),
        );
        GATE_HOLD.observe(self.attempt.class as usize, elapsed);
        if self.acquired.duration_since(self.attempt.started) >= SLOW
            || self
                .attempt
                .trace
                .as_ref()
                .is_some_and(|trace| trace.active_at_start != 0 || trace.request_id.is_some())
        {
            self.attempt
                .record_wait(self.acquired, self.active_at_acquisition, "acquired");
        }
        if let Some(trace) = &self.attempt.trace
            && (elapsed >= SLOW
                || self.attempt.class == GateClass::Publication
                || trace.request_id.is_some())
        {
            record(|| {
                let event = Event::new("application_gate", "hold")
                    .label("owner", self.attempt.class.name())
                    .number("gate_id", trace.gate_id)
                    .number("acquisition_id", trace.id)
                    .number("period", self.period.get())
                    .number("acquired_ns", monotonic_ns(self.acquired))
                    .number("released_ns", monotonic_ns(ended));
                match trace.request_id {
                    Some(id) => event.number("request_id", id),
                    None => event,
                }
            });
        }
    }
}
