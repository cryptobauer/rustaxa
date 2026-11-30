//! Cancels network I/O without taking the packet scheduler lock.

use anyhow::{Result, ensure};
use std::{
    net::{Shutdown, TcpStream},
    sync::{Arc, Mutex, Weak},
};

#[derive(Default)]
pub(super) struct PendingSocket {
    pub(super) stopped: bool,
    pub(super) socket: Option<TcpStream>,
}

/// Cloneable stop signal for every socket owned by one host.
#[derive(Clone, Default)]
pub struct SocketShutdown(Arc<Mutex<ShutdownState>>);

#[derive(Default)]
struct ShutdownState {
    stopping: bool,
    sockets: Vec<Weak<Mutex<PendingSocket>>>,
}

impl SocketShutdown {
    /// Cancels handshakes and wakes outstanding reads and writes before the host joins.
    pub fn stop(&self) {
        let mut state = self.0.lock().expect("socket shutdown lock");
        state.stopping = true;
        for socket in state
            .sockets
            .drain(..)
            .filter_map(|socket| socket.upgrade())
        {
            let mut pending = socket.lock().expect("connection shutdown lock");
            pending.stopped = true;
            if let Some(socket) = &pending.socket {
                let _ = socket.shutdown(Shutdown::Both);
            }
        }
    }

    pub(super) fn register(&self, socket: &Arc<Mutex<PendingSocket>>) -> Result<()> {
        let mut state = self.0.lock().expect("socket shutdown lock");
        ensure!(!state.stopping, "socket host stopped");
        state.sockets.retain(|socket| socket.strong_count() != 0);
        state.sockets.push(Arc::downgrade(socket));
        Ok(())
    }
}
