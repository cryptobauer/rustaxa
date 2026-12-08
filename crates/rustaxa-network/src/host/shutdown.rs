//! Cancels network I/O without taking the packet scheduler lock.

use anyhow::{Result, ensure};
use std::{
    net::{Shutdown, TcpStream},
    sync::{Arc, Mutex, Weak},
    time::Instant,
};

#[cfg(feature = "packet_pipeline_bench")]
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default)]
pub(super) struct PendingSocket {
    pub(super) stopped_at: Option<Instant>,
    pub(super) socket: Option<TcpStream>,
}

impl PendingSocket {
    pub(super) fn stop(&mut self) {
        self.stopped_at.get_or_insert_with(Instant::now);
        if let Some(socket) = &self.socket {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }
}

/// Cloneable stop signal for every socket owned by one host.
#[derive(Clone, Default)]
pub struct SocketShutdown(
    Arc<Mutex<ShutdownState>>,
    #[cfg(feature = "packet_pipeline_bench")] Arc<AtomicBool>,
);

#[derive(Default)]
struct ShutdownState {
    stopping: bool,
    sockets: Vec<Weak<Mutex<PendingSocket>>>,
}

impl SocketShutdown {
    /// Cancels handshakes and wakes outstanding reads and writes before the host joins.
    pub fn stop(&self) {
        #[cfg(feature = "packet_pipeline_bench")]
        self.1.store(true, Ordering::Release);
        let mut state = self.0.lock().expect("socket shutdown lock");
        state.stopping = true;
        for socket in state
            .sockets
            .drain(..)
            .filter_map(|socket| socket.upgrade())
        {
            socket.lock().expect("connection shutdown lock").stop();
        }
    }

    #[cfg(feature = "packet_pipeline_bench")]
    pub(super) fn is_stopped(&self) -> bool {
        self.1.load(Ordering::Acquire)
    }

    pub(super) fn register(&self, socket: &Arc<Mutex<PendingSocket>>) -> Result<()> {
        let mut state = self.0.lock().expect("socket shutdown lock");
        ensure!(!state.stopping, "socket host stopped");
        state.sockets.retain(|socket| socket.strong_count() != 0);
        state.sockets.push(Arc::downgrade(socket));
        Ok(())
    }
}
