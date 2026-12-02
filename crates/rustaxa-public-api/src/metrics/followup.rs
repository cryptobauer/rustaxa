//! Operator metrics for peer startup and public request lifecycle.

use std::fmt::Write;

use rustaxa_execution::production_owner::socket_host::ConnectionMetricsSnapshot;

use super::delivery::{Delivery, Endpoint, ListenerKind};
use super::exposition::write_family;

pub(super) fn write_connections(text: &mut String, snapshot: ConnectionMetricsSnapshot) {
    let attempts = "rustaxa_network_connection_attempts_total";
    let outcomes = "rustaxa_network_connection_outcomes_total";
    let directions = [
        ("inbound", snapshot.inbound),
        ("outbound", snapshot.outbound),
    ];
    write_family(
        text,
        attempts,
        "TCP connection attempts by direction",
        "counter",
    );
    for (direction, counts) in &directions {
        writeln!(
            text,
            r#"{attempts}{{direction="{direction}"}} {}"#,
            counts.attempts
        )
        .unwrap();
    }
    write_family(
        text,
        outcomes,
        "Connection outcomes and downstream peer admission milestones",
        "counter",
    );
    for (direction, counts) in directions {
        for (outcome, count) in [
            ("handshake_failed", counts.handshake_failed),
            ("authenticated", counts.authenticated),
            ("setup_failed", counts.setup_failed),
            ("cancelled", counts.cancelled),
            ("pressure_refused", counts.pressure_refused),
            ("usable", counts.usable),
        ] {
            writeln!(
                text,
                r#"{outcomes}{{direction="{direction}",outcome="{outcome}"}} {count}"#
            )
            .unwrap();
        }
    }
    writeln!(
        text,
        r#"{outcomes}{{direction="outbound",outcome="tcp_dial_failed"}} {}"#,
        snapshot.outbound.tcp_dial_failed
    )
    .unwrap();
}

pub(super) fn write_delivery(text: &mut String, delivery: &Delivery) {
    let requests = Endpoint::ALL.into_iter().zip(delivery.request_lifecycle());
    let in_flight = "rustaxa_api_requests_in_flight";
    write_family(
        text,
        in_flight,
        "Public requests that started and still await reply completion",
        "gauge",
    );
    for (endpoint, snapshot) in requests.clone() {
        writeln!(
            text,
            "{in_flight}{{{}}} {}",
            endpoint.labels(),
            snapshot.in_flight
        )
        .unwrap();
    }

    let unfinished = "rustaxa_api_requests_unfinished_total";
    write_family(
        text,
        unfinished,
        "Public requests that ended before the reply was sent",
        "counter",
    );
    for (endpoint, snapshot) in requests {
        writeln!(
            text,
            "{unfinished}{{{}}} {}",
            endpoint.labels(),
            snapshot.unfinished
        )
        .unwrap();
    }

    let listeners = ListenerKind::ALL
        .into_iter()
        .zip(delivery.listener_accepts());
    let failures = "rustaxa_listener_accept_failures_total";
    write_family(text, failures, "Failed listener accept calls", "counter");
    for (listener, snapshot) in listeners.clone() {
        writeln!(
            text,
            "{failures}{{{}}} {}",
            listener.labels(),
            snapshot.failures
        )
        .unwrap();
    }

    let available = "rustaxa_listener_accept_available";
    if listeners
        .clone()
        .any(|(_, snapshot)| snapshot.available.is_some())
    {
        write_family(
            text,
            available,
            "Active listener is ready or last accepted a connection without error",
            "gauge",
        );
        for (listener, snapshot) in listeners {
            if let Some(accept_available) = snapshot.available {
                writeln!(
                    text,
                    "{available}{{{}}} {}",
                    listener.labels(),
                    u8::from(accept_available)
                )
                .unwrap();
            }
        }
    }
}
