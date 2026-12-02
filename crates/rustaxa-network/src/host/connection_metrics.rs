//! Counts connection attempts and outcomes at the TCP host.

use std::sync::{Arc, Mutex};

/// Connection counters since the transport started.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ConnectionMetricsSnapshot {
    /// Attempts accepted by the TCP listener.
    pub inbound: ConnectionDirectionMetrics,
    /// Attempts that called the TCP dialer.
    pub outbound: ConnectionDirectionMetrics,
}

/// Connection counters for one direction.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ConnectionDirectionMetrics {
    /// Inbound sockets accepted from the listener or outbound TCP dials started.
    pub attempts: u64,
    /// Outbound TCP dials that failed before the RLPx handshake.
    pub tcp_dial_failed: u64,
    /// Failed RLPx session negotiations, including the Hello exchange.
    pub handshake_failed: u64,
    /// Successful RLPx session negotiations before socket admission and native status.
    pub authenticated: u64,
    /// Sockets that could not be prepared for the RLPx handshake.
    pub setup_failed: u64,
    /// Attempts that ended before authentication due to host shutdown.
    pub cancelled: u64,
    /// Authenticated sessions refused by the queue pressure gate.
    pub pressure_refused: u64,
    /// Sessions promoted after native initial status admission, counted once per session.
    pub usable: u64,
}

/// Shared counters for observing connection activity without polling sockets.
#[derive(Clone, Default)]
pub struct ConnectionMetrics(Arc<Mutex<ConnectionMetricsSnapshot>>);

impl ConnectionMetrics {
    /// Copies all counters from one point in time.
    pub fn snapshot(&self) -> ConnectionMetricsSnapshot {
        *self.0.lock().expect("connection metrics lock")
    }

    pub(super) fn attempt(&self, direction: Direction) {
        self.add(direction, |counts| &mut counts.attempts);
    }

    pub(super) fn record(&self, direction: Direction, outcome: Outcome) {
        self.add(direction, |counts| match outcome {
            Outcome::TcpDialFailed => &mut counts.tcp_dial_failed,
            Outcome::HandshakeFailed => &mut counts.handshake_failed,
            Outcome::Authenticated => &mut counts.authenticated,
            Outcome::SetupFailed => &mut counts.setup_failed,
            Outcome::Cancelled => &mut counts.cancelled,
            Outcome::PressureRefused => &mut counts.pressure_refused,
            Outcome::Usable => &mut counts.usable,
        });
    }

    fn add(
        &self,
        direction: Direction,
        counter: impl FnOnce(&mut ConnectionDirectionMetrics) -> &mut u64,
    ) {
        let mut snapshot = self.0.lock().expect("connection metrics lock");
        let counter = counter(match direction {
            Direction::Inbound => &mut snapshot.inbound,
            Direction::Outbound => &mut snapshot.outbound,
        });
        *counter = counter.saturating_add(1);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Direction {
    Inbound,
    Outbound,
}

pub(super) enum Outcome {
    TcpDialFailed,
    HandshakeFailed,
    Authenticated,
    SetupFailed,
    Cancelled,
    PressureRefused,
    Usable,
}
