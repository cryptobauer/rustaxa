//! Measures application mutation gate acquisition on the current thread.

use std::{cell::Cell, time::Instant};

/// Total acquisition time and call count for one measurement scope.
#[derive(Clone, Copy, Default)]
pub struct GateSample {
    /// Elapsed time in the acquisition call, including reentry.
    pub wall_ns: u64,
    /// Number of times the measured code entered the gate.
    pub calls: u64,
}

thread_local! {
    static SAMPLE: Cell<Option<GateSample>> = const { Cell::new(None) };
}

/// Starts a sample on the calling thread.
pub fn start() {
    SAMPLE.set(Some(GateSample::default()));
}

/// Returns the completed sample and disables collection on the calling thread.
pub fn finish() -> GateSample {
    SAMPLE.replace(None).unwrap_or_default()
}

pub(crate) fn measure<T>(acquire: impl FnOnce() -> T) -> T {
    let Some(mut sample) = SAMPLE.get() else {
        return acquire();
    };
    let start = Instant::now();
    let result = acquire();
    sample.wall_ns += start.elapsed().as_nanos() as u64;
    sample.calls += 1;
    SAMPLE.set(Some(sample));
    result
}
