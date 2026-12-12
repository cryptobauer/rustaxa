use rustaxa_types::pbft::PbftBlockLink;
use rustaxa_types::validator_signals::{Event, record};
use std::cell::Cell;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default)]
struct LimitReport(Cell<Option<String>>);

// The budget is created before the service guards. Its fields drop after the guards.
impl Drop for LimitReport {
    fn drop(&mut self) {
        if let Some(message) = self.0.take() {
            let _ = writeln!(std::io::stderr().lock(), "{message}");
        }
    }
}

pub(crate) struct PbftInputBudget<'a> {
    terminal: LimitReport,
    used: u64,
    maximum: u64,
    source: &'static str,
    pub(super) candidate: Option<&'a PbftBlockLink>,
    dag_blocks: Option<u64>,
    unique_hashes: Option<u64>,
}

impl PbftInputBudget<'_> {
    pub(super) fn new(synced: bool, maximum: u64) -> Self {
        Self {
            terminal: LimitReport::default(),
            used: 0,
            maximum,
            source: if synced { "sync" } else { "local" },
            candidate: None,
            dag_blocks: None,
            unique_hashes: None,
        }
    }

    pub(crate) fn charge(&mut self, site: &'static str, bytes: usize) -> bool {
        if let Some(next) = self.used.checked_add(bytes as u64)
            && next <= self.maximum
        {
            self.used = next;
            true
        } else {
            self.report("input_bytes", site, self.used, bytes as u64, self.maximum);
            false
        }
    }

    pub(super) fn permits_dag(&mut self, count: usize, cap: u64) -> bool {
        self.dag_blocks = Some(count as u64);
        self.permits("dag_blocks", "dag_order", count, cap)
    }

    pub(super) fn permits_hashes(&mut self, count: usize, cap: u64) -> bool {
        self.unique_hashes = Some(count as u64);
        self.permits("transactions", "unique_hashes", count, cap)
    }

    pub(super) fn permits(
        &self,
        budget: &'static str,
        site: &'static str,
        count: usize,
        cap: u64,
    ) -> bool {
        if count as u64 > cap {
            self.report(budget, site, 0, count as u64, cap);
            return false;
        }
        true
    }

    #[cold]
    fn report(
        &self,
        budget: &'static str,
        site: &'static str,
        used: u64,
        requested: u64,
        cap: u64,
    ) {
        record(|| {
            let mut event = Event::new("pbft", "input_local_limit")
                .label("source", self.source)
                .label("budget", budget)
                .label("site", site)
                .number("used", used)
                .number("requested", requested)
                .number("cap", cap)
                .number("used_bytes", self.used);
            if let Some(link) = self.candidate {
                event = event
                    .number("period", link.period)
                    .digest("candidate", link.block_hash.0);
            }
            if let Some(count) = self.dag_blocks {
                event = event.number("dag_blocks", count);
            }
            if let Some(count) = self.unique_hashes {
                event = event.number("unique_hashes", count);
            }
            // The worker can exit before the next capture read.
            static REPORTED: AtomicBool = AtomicBool::new(false);
            if !REPORTED.swap(true, Ordering::Relaxed) {
                let number =
                    |value: Option<u64>| value.map_or_else(|| "unknown".into(), |n| n.to_string());
                self.terminal.0.set(Some(format!(
                    "PBFT_INPUT_LOCAL_LIMIT source={} budget={budget} site={site} used={used} requested={requested} cap={cap} used_bytes={} period={} candidate={} dag_blocks={} unique_hashes={}",
                    self.source, self.used, number(self.candidate.map(|link| link.period)),
                    self.candidate.map_or_else(|| "unknown".into(), |link| format!("{:x}", link.block_hash)),
                    number(self.dag_blocks), number(self.unique_hashes)
                )));
            }
            event
        });
    }
}
