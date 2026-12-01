//! Runs one consumer for the bounded Rust ingress queue.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
};

use rtrb::Consumer;

use crate::{
    events::{NetworkEvent, PacketSource},
    peers::PeerRegistry,
};

/// Owns the ingress queue consumer before, during, and after worker operation.
pub(crate) struct Ingress {
    events: Option<Consumer<NetworkEvent>>,
    registry: Arc<PeerRegistry>,
    shutdown: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Ingress {
    pub(crate) fn new(events: Consumer<NetworkEvent>, registry: Arc<PeerRegistry>) -> Self {
        Self {
            events: Some(events),
            registry,
            shutdown: Arc::new(AtomicBool::new(false)),
            worker: None,
        }
    }

    pub(crate) fn start(&mut self, mut consume: impl FnMut(&PacketSource, &[u8]) + Send + 'static) {
        let mut events = self.events.take().expect("ingress can only start once");
        let shutdown = self.shutdown.clone();
        let registry = self.registry.clone();
        self.worker = Some(thread::spawn(move || {
            while !shutdown.load(Ordering::Acquire) {
                match events.pop() {
                    Ok(event) => {
                        if let Err(error) = event.dispatch(
                            |source| {
                                registry
                                    .accepts(&source.peer, source.packet_type)
                                    .unwrap_or(false)
                            },
                            &mut consume,
                        ) {
                            eprintln!("packet dispatch failed: {error}");
                        }
                    }
                    Err(_) => thread::park(),
                }
            }
        }));
    }

    pub(crate) fn wake(&self) {
        if let Some(worker) = &self.worker {
            worker.thread().unpark();
        }
    }
}

impl Drop for Ingress {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        self.wake();
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            eprintln!("packet ingress worker stopped after panic");
        }
    }
}
