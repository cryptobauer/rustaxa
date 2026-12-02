use super::*;

const LABELS: &str = r#"service="rpc",transport="websocket""#;
const LARGE_CALL: &[u8] = br#"{"jsonrpc":"2.0","id":3,"method":"largeReply"}"#;

#[test]
fn websocket_requests_settle_after_send_disconnect_and_shutdown() {
    let metrics = Arc::new(Metrics::default());
    let mut dispatcher = Dispatcher::new();
    dispatcher.register_method("eth_blockNumber", &[], |_| Ok(json!("0x4")));
    dispatcher.register_method("largeReply", &[], |_| {
        Ok(json!("x".repeat(16 * 1024 * 1024)))
    });
    let mut listener = Listener::bind_with_metrics(
        LOCAL.parse().unwrap(),
        2,
        Arc::new(dispatcher),
        Some(Arc::clone(&metrics)),
    )
    .unwrap();
    let address = listener.address();

    let mut socket = connect(address);
    assert_upgrade(&upgrade(&mut socket, ""));
    send(&mut socket, 0x89, b"ping");
    assert_eq!(receive(&mut socket), (0x8a, b"ping".to_vec()));
    assert_request_metrics(&metrics, 0, 0, 0, 0);
    let mut batch = Vec::from(b"[".as_slice());
    batch.extend(CALL);
    batch.push(b',');
    batch.extend(CALL);
    batch.push(b']');
    send(&mut socket, 0x81, &batch);
    let (kind, reply) = receive(&mut socket);
    assert_eq!(kind, 0x81);
    assert_eq!(
        serde_json::from_slice::<Value>(&reply)
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        2
    );
    send(&mut socket, 0x89, b"ping");
    assert_eq!(receive(&mut socket), (0x8a, b"ping".to_vec()));
    assert_request_metrics(&metrics, 0, 0, 1, 2);

    let client = start_partial_reply(address);
    assert_request_metrics(&metrics, 1, 0, 1, 2);
    socket2::SockRef::from(client.get_ref())
        .set_linger(Some(Duration::ZERO))
        .unwrap();
    drop(client);
    let start = Instant::now();
    loop {
        let snapshot = metrics.delivery().request_lifecycle()[Endpoint::RpcWebSocket as usize];
        if snapshot.unfinished == 1 && snapshot.in_flight == 0 {
            break;
        }
        assert!(start.elapsed() < TIMEOUT);
        thread::sleep(Duration::from_millis(1));
    }
    assert_request_metrics(&metrics, 0, 1, 1, 2);

    let _client = start_partial_reply(address);
    assert_request_metrics(&metrics, 1, 1, 1, 2);
    listener.stop();
    assert_request_metrics(&metrics, 0, 2, 1, 2);
}

fn start_partial_reply(address: SocketAddr) -> BufReader<StdStream> {
    let mut socket = connect(address);
    socket2::SockRef::from(socket.get_ref())
        .set_recv_buffer_size(4096)
        .unwrap();
    assert_upgrade(&upgrade(&mut socket, ""));
    send(&mut socket, 0x81, LARGE_CALL);
    let mut header = [0; 2];
    socket.read_exact(&mut header).unwrap();
    assert_eq!(header, [0x81, 127]);
    socket
}

fn assert_request_metrics(
    metrics: &Metrics,
    in_flight: u64,
    unfinished: u64,
    complete: u64,
    items: u64,
) {
    let scrape = metrics.scrape();
    for expected in [
        format!("rustaxa_api_requests_in_flight{{{LABELS}}} {in_flight}"),
        format!("rustaxa_api_requests_unfinished_total{{{LABELS}}} {unfinished}"),
        format!("rustaxa_api_requests_total{{{LABELS},outcome=\"success\"}} {complete}"),
        format!(
            "rustaxa_jsonrpc_reply_items_total{{transport=\"websocket\",outcome=\"success\"}} {items}"
        ),
    ] {
        assert!(scrape.lines().any(|line| line == expected), "{expected}");
    }
}
