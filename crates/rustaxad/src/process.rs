//! Process clock, interruptible consensus waits and synchronous stop signals.

use anyhow::{Result, ensure};
use rustaxa_consensus::{
    ConsensusProcessPort, ConsensusWaitOutcome, ConsensusWaitReport, ConsensusWaitRequest,
};
use std::io;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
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

/// One scheduler's monotonic clock and cancellation state.
pub struct Process {
    started: Instant,
    stopped: Mutex<bool>,
    wake: Condvar,
    ready: AtomicBool,
}

impl Process {
    pub fn new() -> Self {
        Self {
            started: Instant::now(),
            stopped: Mutex::new(false),
            wake: Condvar::new(),
            ready: AtomicBool::new(false),
        }
    }

    pub fn is_ready(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }

    /// Cancels existing and subsequent waits.
    pub fn stop(&self) {
        *self.stopped.lock().expect("consensus stop state") = true;
        self.wake.notify_all();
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
        let stopped = self.stopped.lock().expect("consensus stop state");
        let (stopped, _) = self
            .wake
            .wait_timeout_while(stopped, Duration::from_millis(request.delay_ms), |stop| {
                !*stop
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

    fn stop_requested(&self, _generation: u64) -> bool {
        *self.stopped.lock().expect("consensus stop state")
    }

    fn startup_complete(&self) {
        self.ready.store(true, Ordering::Release);
    }
}
