//! Times the application guard for packets dispatched on this scheduler thread.

use std::{
    cell::Cell,
    time::{Duration, Instant},
};

use super::{OwnerPhase, PACKET_OWNER_TIME, PacketClass, owner_row, sample_packet};
use crate::validator_signals::{Event, capture_enabled, metrics_enabled, record};

#[derive(Clone, Copy)]
struct Dispatch {
    class: PacketClass,
    id: u64,
    at: Instant,
}

thread_local! {
    static DISPATCH: Cell<Option<Dispatch>> = const { Cell::new(None) };
}

struct ResetDispatch(Option<Dispatch>);

impl Drop for ResetDispatch {
    fn drop(&mut self) {
        DISPATCH.set(self.0);
    }
}

/// Runs a synchronous dispatch, retaining only a fixed sample of its timestamps.
pub fn with_packet_dispatch<T>(class: PacketClass, id: u64, dispatch: impl FnOnce() -> T) -> T {
    if !sample_packet(id) || !(metrics_enabled() || capture_enabled()) {
        return dispatch();
    }
    let sample = Dispatch {
        class,
        id,
        at: Instant::now(),
    };
    let _reset = ResetDispatch(DISPATCH.replace(Some(sample)));
    dispatch()
}

/// Records the application guard acquisition and service of a sampled packet.
pub struct OwnerTiming {
    dispatch: Dispatch,
    started: Instant,
    acquired: Option<Instant>,
}

impl OwnerTiming {
    /// Records a dispatch precheck that failed before the admission guard.
    pub fn dispatch_query_failed() {
        if let Some(dispatch) = DISPATCH.get() {
            let elapsed = dispatch.at.elapsed();
            PACKET_OWNER_TIME.observe(owner_row(dispatch.class, OwnerPhase::Wait), elapsed);
            record(|| {
                Event::new("network", "packet_application_owner")
                    .sampled()
                    .label("class", dispatch.class.label())
                    .label("outcome", "dispatch_query_failed")
                    .number("packet_id", dispatch.id)
                    .number(
                        "dispatch_to_query_failure_ns",
                        u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX),
                    )
            });
        }
    }

    /// Starts a span before the application guard is acquired.
    pub fn start() -> Option<Self> {
        Some(Self {
            dispatch: DISPATCH.get()?,
            started: Instant::now(),
            acquired: None,
        })
    }

    /// Marks successful acquisition of the guard.
    pub fn acquired(timing: &mut Option<Self>) {
        if let Some(timing) = timing {
            timing.acquired = Some(Instant::now());
        }
    }
}

impl Drop for OwnerTiming {
    fn drop(&mut self) {
        let finish = Instant::now();
        let wait = self.acquired.unwrap_or(finish) - self.dispatch.at;
        PACKET_OWNER_TIME.observe(owner_row(self.dispatch.class, OwnerPhase::Wait), wait);
        let active = self.acquired.map(|at| finish - at);
        if let Some(active) = active {
            PACKET_OWNER_TIME.observe(owner_row(self.dispatch.class, OwnerPhase::Active), active);
        }
        record(|| {
            let nanos = |duration: Duration| u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX);
            let event = Event::new("network", "packet_application_owner")
                .sampled()
                .label("class", self.dispatch.class.label())
                .number("packet_id", self.dispatch.id)
                .number("before_acquire_ns", nanos(self.started - self.dispatch.at))
                .number("dispatch_to_owner_ns", nanos(wait));
            if let Some(active) = active {
                event
                    .label("outcome", "acquired")
                    .number("active_ns", nanos(active))
            } else {
                event.label("outcome", "acquisition_failed")
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_time_requires_guard_acquisition() {
        let wait = owner_row(PacketClass::Vote, OwnerPhase::Wait);
        let active = owner_row(PacketClass::Vote, OwnerPhase::Active);
        let baseline_wait = PACKET_OWNER_TIME.count(wait);
        let baseline_active = PACKET_OWNER_TIME.count(active);

        with_packet_dispatch(PacketClass::Vote, 1, || {
            let _timing = OwnerTiming::start().expect("sampled acquisition");
            std::thread::sleep(Duration::from_millis(10));
        });
        assert_eq!(PACKET_OWNER_TIME.count(wait), baseline_wait + 1);
        assert_eq!(PACKET_OWNER_TIME.count(active), baseline_active);

        with_packet_dispatch(PacketClass::Vote, 1, || {
            let mut timing = OwnerTiming::start();
            let waiting = timing.as_ref().unwrap().started;
            let pause = Duration::from_millis(10);
            std::thread::sleep(pause);
            OwnerTiming::acquired(&mut timing);
            let timing = timing.unwrap();
            let acquired = timing.acquired.unwrap();
            assert!(acquired.duration_since(waiting) >= pause);
            assert!(acquired.duration_since(timing.dispatch.at) >= pause);
        });
        assert_eq!(PACKET_OWNER_TIME.count(wait), baseline_wait + 2);
        assert_eq!(PACKET_OWNER_TIME.count(active), baseline_active + 1);
    }
}
