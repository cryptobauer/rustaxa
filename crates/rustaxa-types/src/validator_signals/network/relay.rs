//! Measures one retained relay from enqueue to physical socket write.

use std::time::Instant;

use super::{DEFERRED_RELAY_TIME, RelayClass, RelayPhase, relay_row, sample_packet};
use crate::validator_signals::metrics_enabled;

/// Start time of a sampled relay that was held for its exact peer's writer.
pub struct RelayTiming {
    class: RelayClass,
    retained: Instant,
}

impl RelayTiming {
    /// Marks successful retention for a relay sample.
    pub fn retain(class: RelayClass, effect_id: u64) -> Option<Self> {
        (sample_packet(effect_id) && metrics_enabled()).then(|| Self {
            class,
            retained: Instant::now(),
        })
    }

    /// Counts time from retention to the start of the socket writer.
    pub fn writing(&self, started: Instant) {
        DEFERRED_RELAY_TIME.observe(
            relay_row(self.class, RelayPhase::Wait),
            started - self.retained,
        );
    }

    /// Counts the elapsed local write when the writer attempted socket I/O.
    pub fn completed(self, started: Instant, completed: Instant) {
        DEFERRED_RELAY_TIME.observe(
            relay_row(self.class, RelayPhase::Writing),
            completed - started,
        );
    }
}
