//! Process clock, interruptible consensus waits and synchronous stop signals.

use anyhow::{Result, ensure};
use rustaxa_consensus::{
    ConsensusProcessPort, ConsensusWaitOutcome, ConsensusWaitReport, ConsensusWaitRequest,
};
use std::io;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Stop signals blocked in this thread and all workers that inherit its mask.
pub struct StopSignals(libc::sigset_t);

impl StopSignals {
    /// Call before starting any worker threads.
    pub fn block() -> Result<Self> {
        let mut set = MaybeUninit::<libc::sigset_t>::uninit();
        // SAFETY: sigemptyset initializes the set before it is filled and read.
        unsafe {
            libc::sigemptyset(set.as_mut_ptr());
            let mut set = set.assume_init();
            libc::sigaddset(&mut set, libc::SIGINT);
            libc::sigaddset(&mut set, libc::SIGTERM);
            let error = libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
            ensure!(
                error == 0,
                "Cannot block stop signals: {}",
                io::Error::from_raw_os_error(error)
            );
            Ok(Self(set))
        }
    }

    /// Returns the name of a pending stop signal, if one arrives before timeout.
    #[cfg(not(target_os = "macos"))]
    pub fn wait(&self, timeout: Duration) -> io::Result<Option<&'static str>> {
        let timeout = libc::timespec {
            tv_sec: timeout.as_secs() as libc::time_t,
            tv_nsec: timeout.subsec_nanos().into(),
        };
        // SAFETY: the signal set and timeout are initialized and live for the call.
        match unsafe { libc::sigtimedwait(&self.0, std::ptr::null_mut(), &timeout) } {
            libc::SIGINT => Ok(Some("sigint")),
            libc::SIGTERM => Ok(Some("sigterm")),
            _ => {
                let error = io::Error::last_os_error();
                match error.raw_os_error() {
                    Some(libc::EAGAIN | libc::EINTR) => Ok(None),
                    _ => Err(error),
                }
            }
        }
    }

    /// Poll before and after sleep. A signal during sleep can wait until the timeout.
    #[cfg(target_os = "macos")]
    pub fn wait(&self, timeout: Duration) -> io::Result<Option<&'static str>> {
        let signal = self.pending_stop()?;
        if signal.is_some() || timeout.is_zero() {
            return Ok(signal);
        }
        std::thread::sleep(timeout);
        self.pending_stop()
    }

    #[cfg(target_os = "macos")]
    fn pending_stop(&self) -> io::Result<Option<&'static str>> {
        let mut pending = MaybeUninit::<libc::sigset_t>::uninit();
        // SAFETY: sigpending writes the pending set on success.
        if unsafe { libc::sigpending(pending.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: sigpending succeeded and initialized the set.
        let pending = unsafe { pending.assume_init() };
        // SAFETY: pending is initialized and both signal numbers are valid.
        if unsafe {
            libc::sigismember(&pending, libc::SIGINT) != 1
                && libc::sigismember(&pending, libc::SIGTERM) != 1
        } {
            return Ok(None);
        }
        let mut signal = 0;
        // SAFETY: The set and output are valid. All threads block these signals
        // and only this thread waits for them, so the stop signal stays pending.
        let error = unsafe { libc::sigwait(&self.0, &mut signal) };
        match (error, signal) {
            (0, libc::SIGINT) => Ok(Some("sigint")),
            (0, libc::SIGTERM) => Ok(Some("sigterm")),
            (0, _) => Err(io::Error::other("Unexpected stop signal")),
            _ => Err(io::Error::from_raw_os_error(error)),
        }
    }
}

#[derive(Default)]
struct SchedulerWait {
    stopped: Mutex<bool>,
    wake: Condvar,
}

/// One scheduler's monotonic clock and cancellation state.
pub struct Process {
    started: Instant,
    scheduler: Arc<SchedulerWait>,
    ready: AtomicBool,
}

impl Process {
    pub fn new() -> Self {
        Self {
            started: Instant::now(),
            scheduler: Arc::default(),
            ready: AtomicBool::new(false),
        }
    }

    fn wait_until(
        &self,
        request: &ConsensusWaitRequest,
        ready: Option<&AtomicBool>,
    ) -> Result<ConsensusWaitReport> {
        let stopped = self.scheduler.stopped.lock().expect("consensus stop state");
        let (stopped, _) = self
            .scheduler
            .wake
            .wait_timeout_while(stopped, Duration::from_millis(request.delay_ms), |stop| {
                !*stop && ready.is_none_or(|flag| !flag.load(Ordering::Acquire))
            })
            .expect("consensus stop state");
        Ok(ConsensusWaitReport {
            effect_id: request.effect_id,
            outcome: if *stopped {
                ConsensusWaitOutcome::Stopped
            } else {
                ConsensusWaitOutcome::Elapsed
            },
        })
    }

    pub fn is_ready(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }

    /// Cancels existing and subsequent waits.
    pub fn stop(&self) {
        *self.scheduler.stopped.lock().expect("consensus stop state") = true;
        self.scheduler.wake.notify_all();
    }
}

impl ConsensusProcessPort for Process {
    fn now_millis(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    fn unix_time_seconds(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
    }

    fn wait(&self, request: &ConsensusWaitRequest) -> Result<ConsensusWaitReport> {
        self.wait_until(request, None)
    }

    fn proof_waker(&self) -> Option<Box<dyn FnOnce() + Send>> {
        let scheduler = Arc::clone(&self.scheduler);
        Some(Box::new(move || {
            // Serialize notification with the predicate check and entry
            // into the wait. The worker already set its completion flag.
            let _guard = scheduler.stopped.lock().expect("consensus stop state");
            scheduler.wake.notify_all();
        }))
    }

    fn wait_for_proof(
        &self,
        request: &ConsensusWaitRequest,
        ready: &AtomicBool,
    ) -> Result<ConsensusWaitReport> {
        self.wait_until(request, Some(ready))
    }

    fn stop_requested(&self, _generation: u64) -> bool {
        *self.scheduler.stopped.lock().expect("consensus stop state")
    }

    fn startup_complete(&self) {
        self.ready.store(true, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> ConsensusWaitRequest {
        ConsensusWaitRequest {
            effect_id: rustaxa_consensus::ConsensusEffectId {
                generation: 2,
                sequence: 3,
            },
            delay_ms: 5000,
        }
    }

    #[test]
    fn proof_ready_before_wait_and_stop_takes_priority() {
        let process = Process::new();
        let ready = AtomicBool::new(true);
        process.proof_waker().unwrap()();
        let start = Instant::now();
        let report = process.wait_for_proof(&request(), &ready).unwrap();
        assert_eq!(report.effect_id, request().effect_id);
        assert_eq!(report.outcome, ConsensusWaitOutcome::Elapsed);
        assert!(start.elapsed() < Duration::from_secs(2));
        process.stop();
        assert_eq!(
            process.wait_for_proof(&request(), &ready).unwrap().outcome,
            ConsensusWaitOutcome::Stopped
        );
    }

    #[test]
    fn completion_and_stop_interrupt_pending_proof_waits() {
        for stop in [false, true] {
            let process = Process::new();
            let ready = AtomicBool::new(false);
            let wake = process.proof_waker().unwrap();
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    let report = process.wait_for_proof(&request(), &ready).unwrap();
                    tx.send(report.outcome).unwrap();
                });
                process.proof_waker().unwrap()();
                assert!(rx.recv_timeout(Duration::from_millis(20)).is_err());
                if stop {
                    process.stop();
                } else {
                    ready.store(true, Ordering::Release);
                    wake();
                }
                let expected = if stop {
                    ConsensusWaitOutcome::Stopped
                } else {
                    ConsensusWaitOutcome::Elapsed
                };
                assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), expected);
            });
        }
    }

    #[test]
    fn ordinary_timer_ignores_proof_notifications() {
        let process = Process::new();
        let mut timer = request();
        timer.delay_ms = 50;
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for _ in 0..5 {
                    std::thread::sleep(Duration::from_millis(5));
                    process.proof_waker().unwrap()();
                }
            });
            let start = Instant::now();
            let report = process.wait(&timer).unwrap();
            assert_eq!(report.outcome, ConsensusWaitOutcome::Elapsed);
            assert!(start.elapsed() >= Duration::from_millis(timer.delay_ms));
        });
    }

    #[test]
    fn pending_proof_keeps_frontier_timeout() {
        let process = Process::new();
        let mut timer = request();
        timer.delay_ms = 10;
        let start = Instant::now();
        let report = process
            .wait_for_proof(&timer, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(report.outcome, ConsensusWaitOutcome::Elapsed);
        assert!(start.elapsed() >= Duration::from_millis(10));
    }
}
