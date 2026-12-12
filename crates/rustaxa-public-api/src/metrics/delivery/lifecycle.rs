//! Track listener availability and request lifetimes. Dropping a request
//! before completion records an unfinished request and releases its in-flight count.

use std::sync::atomic::{AtomicU8, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use super::{Delivery, Endpoint, Outcome, RpcItems};

#[derive(Clone, Copy)]
pub(crate) enum ListenerKind {
    RpcHttp,
    RpcWebSocket,
    GraphqlHttp,
    MetricsHttp,
}

impl ListenerKind {
    pub(crate) const ALL: [Self; 4] = [
        Self::RpcHttp,
        Self::RpcWebSocket,
        Self::GraphqlHttp,
        Self::MetricsHttp,
    ];

    pub(crate) fn labels(self) -> &'static str {
        match self {
            Self::RpcHttp => Endpoint::RpcHttp.labels(),
            Self::RpcWebSocket => Endpoint::RpcWebSocket.labels(),
            Self::GraphqlHttp => Endpoint::GraphqlHttp.labels(),
            Self::MetricsHttp => r#"service="metrics",transport="http""#,
        }
    }
}

#[derive(Clone, Copy)]
#[repr(u8)]
pub(crate) enum AcceptAvailability {
    Inactive,
    Available,
    Failed,
}

#[derive(Default)]
pub(super) struct ListenerAccept {
    failures: AtomicU64,
    availability: AtomicU8,
}

#[derive(Clone, Copy)]
pub(crate) struct ListenerAcceptSnapshot {
    pub(crate) failures: u64,
    pub(crate) available: Option<bool>,
}

#[derive(Default)]
pub(super) struct RequestLifecycle {
    in_flight: AtomicU64,
    unfinished: AtomicU64,
}

#[derive(Clone, Copy)]
pub(crate) struct RequestLifecycleSnapshot {
    pub(crate) in_flight: u64,
    pub(crate) unfinished: u64,
}

impl Delivery {
    pub(crate) fn start_request(&self, endpoint: Endpoint) -> Request<'_> {
        self.request_lifecycle[endpoint as usize]
            .in_flight
            .fetch_add(1, Relaxed);
        Request {
            delivery: self,
            endpoint,
            started: Instant::now(),
            finished: false,
        }
    }

    pub(crate) fn request_lifecycle(&self) -> [RequestLifecycleSnapshot; Endpoint::ALL.len()] {
        self.request_lifecycle
            .each_ref()
            .map(|request| RequestLifecycleSnapshot {
                in_flight: request.in_flight.load(Relaxed),
                unfinished: request.unfinished.load(Relaxed),
            })
    }

    pub(crate) fn accept_failed(&self, kind: ListenerKind) {
        self.listener_accepts[kind as usize]
            .failures
            .fetch_add(1, Relaxed);
        self.set_accept_availability(kind, AcceptAvailability::Failed);
    }

    pub(crate) fn set_accept_availability(
        &self,
        kind: ListenerKind,
        availability: AcceptAvailability,
    ) {
        self.listener_accepts[kind as usize]
            .availability
            .store(availability as u8, Relaxed);
    }

    pub(crate) fn listener_accepts(&self) -> [ListenerAcceptSnapshot; ListenerKind::ALL.len()] {
        self.listener_accepts
            .each_ref()
            .map(|accept| ListenerAcceptSnapshot {
                failures: accept.failures.load(Relaxed),
                available: match accept.availability.load(Relaxed) {
                    value if value == AcceptAvailability::Available as u8 => Some(true),
                    value if value == AcceptAvailability::Failed as u8 => Some(false),
                    _ => None,
                },
            })
    }
}

pub(crate) struct Request<'a> {
    delivery: &'a Delivery,
    endpoint: Endpoint,
    started: Instant,
    finished: bool,
}

impl Request<'_> {
    pub(crate) fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    pub(crate) fn complete(mut self, outcome: Outcome, items: RpcItems) {
        self.delivery
            .record_request(self.endpoint, outcome, items, self.elapsed());
        self.finished = true;
    }
}

impl Drop for Request<'_> {
    fn drop(&mut self) {
        let lifecycle = &self.delivery.request_lifecycle[self.endpoint as usize];
        if !self.finished {
            lifecycle.unfinished.fetch_add(1, Relaxed);
        }
        lifecycle.in_flight.fetch_sub(1, Relaxed);
    }
}
