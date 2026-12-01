//! Bounded shutdown with both writable and stalled sessions.

use super::*;

#[test]
fn websocket_quiesce_delivers_final_notifications_and_closes_slow_clients() {
    use events::Observation;
    use std::sync::atomic::{AtomicBool, Ordering};
    use subscriptions::Topic;

    let called = Arc::new(AtomicBool::new(false));
    let mut late_dispatcher = Dispatcher::new();
    late_dispatcher.register_method("lateRequest", &[], {
        let called = Arc::clone(&called);
        move |_| {
            called.store(true, Ordering::Relaxed);
            Ok(Value::Null)
        }
    });
    let events = Arc::new(Events::default());
    let mut listener = Listener::bind_with_events(
        LOCAL.parse().unwrap(),
        2,
        Arc::new(late_dispatcher),
        None,
        Arc::clone(&events),
    )
    .unwrap();
    let address = listener.address();
    let mut fast = connect(address);
    assert_upgrade(&upgrade(&mut fast, ""));
    assert_eq!(
        subscribe(&mut fast, json!(["newPendingTransactions"])),
        "0x1"
    );

    let mut slow = connect(address);
    socket2::SockRef::from(slow.get_ref())
        .set_recv_buffer_size(2048)
        .unwrap();
    assert_upgrade(&upgrade(&mut slow, ""));
    assert_eq!(subscribe(&mut slow, json!(["newDagBlocks"])), "0x1");
    let mut unfinished = connect(address);
    unfinished
        .get_mut()
        .write_all(b"GET / HTTP/1.1\r\n")
        .unwrap();

    listener.quiesce();
    send(
        &mut fast,
        0x81,
        br#"{"jsonrpc":"2.0","id":1,"method":"lateRequest"}"#,
    );
    events.publish([Observation::basic(
        Topic::DagBlocks,
        json!("x".repeat(8 * 1024 * 1024)),
    )]);
    events.observe_pending_transaction([0x01; 32]);
    events.observe_pending_transaction([0x02; 32]);
    let started = Instant::now();
    listener.finish();
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(!called.load(Ordering::Relaxed));
    assert_eq!(
        notification(&mut fast, "0x1"),
        format!("0x{}", "01".repeat(32))
    );
    assert_eq!(
        notification(&mut fast, "0x1"),
        format!("0x{}", "02".repeat(32))
    );
    assert!(!events.has_subscribers(&[Topic::PendingTransactions, Topic::DagBlocks]));
    let closed = unfinished.read(&mut [0; 1]);
    assert!(
        matches!(closed, Ok(0))
            || matches!(closed, Err(error) if error.kind() == io::ErrorKind::ConnectionReset)
    );
    assert!(StdStream::connect_timeout(&address, TIMEOUT).is_err());
    Listener::bind(address, 1, dispatcher()).unwrap();
}
