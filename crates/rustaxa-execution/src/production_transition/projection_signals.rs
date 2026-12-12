//! Records proof reuse, lookups and elapsed time for a projection when capture is active.
//! A missing CPU sample makes the cumulative CPU time unavailable.

use rustaxa_types::validator_signals::rpc::thread_cpu_ns;
use rustaxa_types::validator_signals::{Event, capture_enabled, record};
use std::time::{Duration, Instant};

pub(super) struct ProjectionWork {
    elapsed: Duration,
    cpu_ns: Option<u64>,
    account_lookups: u64,
    storage_lookups: u64,
    reused_proofs: u64,
}

pub(super) struct Timer {
    began: Instant,
    cpu_began: Option<u64>,
}

impl ProjectionWork {
    pub(super) fn for_capture() -> Option<Self> {
        capture_enabled().then_some(Self {
            elapsed: Duration::ZERO,
            cpu_ns: Some(0),
            account_lookups: 0,
            storage_lookups: 0,
            reused_proofs: 0,
        })
    }

    pub(super) fn start(&self) -> Timer {
        Timer {
            began: Instant::now(),
            cpu_began: thread_cpu_ns(),
        }
    }

    pub(super) fn finish(&mut self, timer: Timer, account_lookups: usize, storage_lookups: usize) {
        self.elapsed += timer.began.elapsed();
        self.cpu_ns = self.cpu_ns.zip(timer.cpu_began).and_then(|(total, began)| {
            Some(total.saturating_add(thread_cpu_ns()?.saturating_sub(began)))
        });
        self.account_lookups += account_lookups as u64;
        self.storage_lookups += storage_lookups as u64;
    }

    pub(super) fn reuse(&mut self, hits: u64) {
        self.reused_proofs += hits;
    }

    pub(super) fn record(self, period: u64, projection_hash: [u8; 32]) {
        record(|| {
            let event = Event::new("publication", "execution_projection")
                .number("period", period)
                .digest("projection_hash", projection_hash)
                .number(
                    "elapsed_ns",
                    u64::try_from(self.elapsed.as_nanos()).unwrap_or(u64::MAX),
                )
                .number("account_row_lookups", self.account_lookups)
                .number("storage_row_lookups", self.storage_lookups)
                .number("reused_proofs", self.reused_proofs);
            match self.cpu_ns {
                Some(cpu) => event.number("thread_cpu_ns", cpu),
                None => event,
            }
        });
    }
}
