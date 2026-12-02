//! Structured logging with a bounded output queue and live profile reload.

mod file;
mod output;
mod route;
#[cfg(test)]
mod tests;

use self::output::{DiagnosticField, Outputs, emit_diagnostic};
use self::route::{Router, subscriber};
use anyhow::{Context, Result};
use chrono::Local;
use rustaxa_config::{HostLogging, LoggingReload};
use std::collections::HashSet;
use std::io::{self, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tracing::Level;

const QUEUE_CAPACITY: usize = 4096;
const RELOAD_INTERVAL: Duration = Duration::from_secs(1);

pub(crate) struct Logging {
    router: Arc<Router>,
    worker: Option<JoinHandle<Result<()>>>,
}

impl Logging {
    pub(crate) fn start(settings: &HostLogging, reload: Box<LoggingReload>) -> Result<Self> {
        let (routes, outputs) = Outputs::open(settings, None)?;
        let (router, receiver) = Router::new(routes, outputs.stderr_format(), QUEUE_CAPACITY);
        let worker = thread::Builder::new()
            .name("logging-output".into())
            .spawn({
                let router = Arc::clone(&router);
                move || run_worker(&router, receiver, outputs, *reload)
            })
            .context("start logging output worker")?;
        let mut logging = Self {
            router,
            worker: Some(worker),
        };
        if let Err(error) = tracing::subscriber::set_global_default(subscriber(&logging.router)) {
            let _ = logging.shutdown();
            return Err(error).context("install validator log subscriber");
        }
        Ok(logging)
    }

    pub(crate) fn drop_counter(&self) -> Arc<AtomicU64> {
        self.router.drop_counter()
    }

    /// Reports a fatal supervisor failure even when the event is filtered out.
    pub(crate) fn fatal_on_stderr(&self, event: &str, message: &str) {
        emit_diagnostic(
            self.router.stderr_format(),
            Level::ERROR,
            "rustaxa::validator",
            event,
            message,
            None,
        );
    }

    /// Stops accepting records and drains the queue before closing files.
    pub(crate) fn shutdown(&mut self) -> Result<()> {
        self.router.stop();
        self.worker.take().map_or(Ok(()), |worker| {
            worker
                .join()
                .map_err(|_| anyhow::anyhow!("logging output worker panicked"))?
        })
    }
}

impl Drop for Logging {
    fn drop(&mut self) {
        if let Err(error) = self.shutdown() {
            let _ = writeln!(io::stderr().lock(), "Logging shutdown failed: {error:#}");
        }
    }
}

struct Record {
    destinations: Vec<usize>,
    bytes: Vec<u8>,
}

fn run_worker(
    router: &Router,
    mut receiver: mpsc::Receiver<Record>,
    mut outputs: Outputs,
    mut reload: LoggingReload,
) -> Result<()> {
    let mut reload_failed = false;
    let mut reported_drops = 0;
    let drop_counter = router.drop_counter();
    let mut next_check = Instant::now() + RELOAD_INTERVAL;
    let unreserved = HashSet::new();
    loop {
        let wait = next_check.saturating_duration_since(Instant::now());
        match receiver.recv_timeout(wait) {
            Ok(record) => outputs.write(record, Local::now().naive_local(), &unreserved),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if Instant::now() < next_check || !router.is_running() {
            continue;
        }
        next_check = Instant::now() + RELOAD_INTERVAL;
        report_drops(&drop_counter, &mut reported_drops, &outputs);
        let replacement = reload.poll_logging().and_then(|settings| {
            settings
                .map(|settings| Outputs::open(&settings, Some(&outputs)))
                .transpose()
        });
        match replacement {
            Ok(candidate) => {
                if let Some((routes, mut replacement)) = candidate {
                    let Some(next_receiver) = router.replace(routes, replacement.stderr_format())
                    else {
                        continue;
                    };
                    // Retain the old routes for events that are still being formatted.
                    let reserved = replacement.paths();
                    for record in receiver {
                        outputs.write(record, Local::now().naive_local(), &reserved);
                    }
                    receiver = next_receiver;
                    replacement.activate(&mut outputs);
                    if let Err(error) = outputs.finish(&replacement.paths()) {
                        replacement.diagnostic(
                            Level::WARN,
                            "log_close_failed",
                            &format!("{error:#}"),
                            None,
                        );
                    }
                    outputs = replacement;
                    reload.accept_logging();
                    tracing::info!(target: "rustaxa::logging", event = "log_reload_completed", "Logging configuration reloaded");
                }
                if std::mem::take(&mut reload_failed) {
                    outputs.diagnostic(
                        Level::INFO,
                        "log_reload_recovered",
                        "Logging reload recovered",
                        None,
                    );
                }
            }
            Err(error) => {
                if !std::mem::replace(&mut reload_failed, true) {
                    outputs.diagnostic(
                        Level::WARN,
                        "log_reload_failed",
                        &format!("{error:#}"),
                        None,
                    );
                }
            }
        }
    }
    report_drops(&drop_counter, &mut reported_drops, &outputs);
    outputs.finish(&Default::default())
}

fn newly_dropped(counter: &AtomicU64, reported: &mut u64) -> u64 {
    let total = counter.load(Ordering::Relaxed);
    total.wrapping_sub(std::mem::replace(reported, total))
}

fn report_drops(counter: &AtomicU64, reported: &mut u64, outputs: &Outputs) {
    let dropped = newly_dropped(counter, reported);
    if dropped > 0 {
        outputs.diagnostic(
            Level::WARN,
            "log_records_dropped",
            "Logging output queue full",
            Some(DiagnosticField::Dropped(dropped)),
        );
    }
}
