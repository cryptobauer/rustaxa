//! Wire checks with a raw TCP client and an independent DEFLATE codec.

mod lag;
mod lifecycle;
mod shutdown;

use super::*;

use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream as StdStream;

const LOCAL: &str = "127.0.0.1:0";
const TIMEOUT: Duration = Duration::from_secs(3);
const CALL: &[u8] = br#"{"jsonrpc":"2.0","id":1,"method":"eth_blockNumber"}"#;
const REPLY: &[u8] = br#"{"id":1,"jsonrpc":"2.0","result":"0x4"}"#;
const OFFER: &str = "permessage-deflate; client_max_window_bits; server_max_window_bits=15";
const NEGOTIATED: &str = "permessage-deflate; server_max_window_bits=14; client_max_window_bits=14";

fn dispatcher() -> Arc<Dispatcher> {
    let mut dispatcher = Dispatcher::new();
    dispatcher.register_method("eth_blockNumber", &[], |_| Ok(json!("0x4")));
    dispatcher.register_method("eth_chainId", &[], |_| Ok(json!("0x34b")));
    Arc::new(dispatcher)
}

fn connect(address: SocketAddr) -> BufReader<StdStream> {
    let socket = StdStream::connect_timeout(&address, TIMEOUT).unwrap();
    socket.set_read_timeout(Some(TIMEOUT)).unwrap();
    socket.set_write_timeout(Some(TIMEOUT)).unwrap();
    BufReader::new(socket)
}

fn upgrade(socket: &mut BufReader<StdStream>, extra: &str) -> String {
    let request = format!(
        "GET /rpc HTTP/1.1\r\nHost: localhost\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n{extra}\r\n"
    );
    socket.get_mut().write_all(request.as_bytes()).unwrap();
    let mut response = String::new();
    loop {
        let mut line = String::new();
        assert!(socket.read_line(&mut line).unwrap() > 0);
        response.push_str(&line);
        if line == "\r\n" {
            return response;
        }
    }
}

fn assert_upgrade(response: &str) {
    assert!(response.starts_with("HTTP/1.1 101 Switching Protocols\r\n"));
    assert_eq!(header(response, "upgrade"), Some("websocket"));
    assert_eq!(header(response, "connection"), Some("Upgrade"));
    assert_eq!(
        header(response, "sec-websocket-accept"),
        Some("s3pPLMBiTxaQ9kYGzzhZRbK+xOo=")
    );
    assert_eq!(
        header(response, "server"),
        Some("Boost.Beast/356 websocket-server-async")
    );
}

fn header<'a>(response: &'a str, name: &str) -> Option<&'a str> {
    response
        .lines()
        .filter_map(|line| line.split_once(": "))
        .find_map(|(field, value)| field.eq_ignore_ascii_case(name).then_some(value))
}

fn send(socket: &mut BufReader<StdStream>, first_byte: u8, data: &[u8]) {
    let mask = [10, 21, 32, 43];
    let mut bytes = vec![first_byte];
    if data.len() < 126 {
        bytes.push(0x80 | u8::try_from(data.len()).unwrap());
    } else {
        bytes.push(0xfe);
        bytes.extend_from_slice(&u16::try_from(data.len()).unwrap().to_be_bytes());
    }
    bytes.extend_from_slice(&mask);
    bytes.extend(
        data.iter()
            .enumerate()
            .map(|(i, byte)| byte ^ mask[i % mask.len()]),
    );
    socket.get_mut().write_all(&bytes).unwrap();
}

fn receive(socket: &mut BufReader<StdStream>) -> (u8, Vec<u8>) {
    let mut header = [0; 2];
    socket.read_exact(&mut header).unwrap();
    assert_eq!(header[1] & 0x80, 0);
    let size = match header[1] {
        126 => {
            let mut length = [0; 2];
            socket.read_exact(&mut length).unwrap();
            u16::from_be_bytes(length) as usize
        }
        127 => panic!("unexpected large frame"),
        size => usize::from(size),
    };
    let mut data = vec![0; size];
    socket.read_exact(&mut data).unwrap();
    (header[0], data)
}

#[test]
fn websocket_upgrade_and_deliver_fragmented_calls_and_batches() {
    let metrics = Arc::new(Metrics::default());
    let listener = Listener::bind_with_metrics(
        LOCAL.parse().unwrap(),
        2,
        dispatcher(),
        Some(Arc::clone(&metrics)),
    )
    .unwrap();
    let mut socket = connect(listener.address());
    let reply = upgrade(&mut socket, "X-Real-IP: 192.0.2.5\r\n");
    assert_upgrade(&reply);
    assert_eq!(header(&reply, "sec-websocket-extensions"), None);
    send(&mut socket, 0x01, &CALL[..20]);
    send(&mut socket, 0x89, b"ping");
    assert_eq!(receive(&mut socket), (0x8a, b"ping".to_vec()));
    send(&mut socket, 0x80, &CALL[20..]);
    assert_eq!(receive(&mut socket), (0x81, REPLY.to_vec()));

    send(
        &mut socket,
        0x81,
        br#"[{"jsonrpc":"2.0","id":2,"method":"eth_chainId"},{"jsonrpc":"2.0","id":"missing","method":"listener_method_missing","params":[]}]"#,
    );
    let (kind, reply) = receive(&mut socket);
    assert_eq!(kind, 0x81);
    assert_eq!(
        serde_json::from_slice::<Value>(&reply).unwrap(),
        json!([
            {"id": 2, "jsonrpc": "2.0", "result": "0x34b"},
            {
                "error": {
                    "code": -32601,
                    "message": "METHOD_NOT_FOUND: The method being requested is not available on this server",
                },
                "id": "missing",
                "jsonrpc": "2.0",
            },
        ])
    );

    send(&mut socket, 0x81, b"{");
    assert_eq!(receive(&mut socket), (0x81, Vec::new()));
    send(&mut socket, 0x82, CALL);
    assert_eq!(receive(&mut socket), (0x81, REPLY.to_vec()));
    send(&mut socket, 0x88, &[3, 232]);
    assert_eq!(receive(&mut socket), (0x88, vec![3, 232]));

    let scrape = metrics.scrape();
    assert!(scrape.lines().any(|line| line.contains("_count{")
        && line.contains("\"WebSocket\"")
        && line.contains("\"192.0.2.5\"")
        && line.contains("\"eth_blockNumber\"")
        && line.ends_with(" 2")));
}

#[test]
fn websocket_deflate_cap_and_compressed_round_trip() {
    let listener = Listener::bind(LOCAL.parse().unwrap(), 1, dispatcher()).unwrap();
    let mut socket = connect(listener.address());
    let response = upgrade(
        &mut socket,
        &format!("Sec-WebSocket-Extensions: {OFFER}\r\n"),
    );
    assert_upgrade(&response);
    assert_eq!(
        header(&response, "sec-websocket-extensions"),
        Some(NEGOTIATED)
    );

    let mut compressor = Compress::new(Compression::default(), false);
    let mut decompressor = Decompress::new(false);
    let trailer = [0, 0, 0xff, 0xff];
    for (request, expected) in [(CALL, REPLY), (b"{", b""), (CALL, REPLY)] {
        let mut compressed = Vec::with_capacity(256);
        compressor
            .compress_vec(request, &mut compressed, FlushCompress::Sync)
            .unwrap();
        assert!(compressed.ends_with(&trailer));
        compressed.truncate(compressed.len() - trailer.len());
        send(&mut socket, 0xc1, &compressed);

        let (kind, mut response) = receive(&mut socket);
        if expected.is_empty() {
            assert_eq!((kind, response), (0x81, Vec::new()));
            continue;
        }
        assert_eq!(kind, 0xc1);
        response.extend_from_slice(&trailer);
        let mut decoded = Vec::with_capacity(256);
        decompressor
            .decompress_vec(&response, &mut decoded, FlushDecompress::Sync)
            .unwrap();
        assert_eq!(decoded, expected);
    }
}

#[test]
fn websocket_declines_offers_without_client_window() {
    let listener = Listener::bind(LOCAL.parse().unwrap(), 1, dispatcher()).unwrap();
    let mut socket = connect(listener.address());
    let reply = upgrade(
        &mut socket,
        "Sec-WebSocket-Extensions: permessage-deflate\r\n",
    );
    assert_upgrade(&reply);
    assert_eq!(header(&reply, "sec-websocket-extensions"), None);
}

#[test]
fn websocket_stop_releases_live_connections_and_allows_same_port_restart() {
    let events = Arc::new(Events::default());
    let mut listener = Listener::bind_with_events(
        LOCAL.parse().unwrap(),
        1,
        dispatcher(),
        None,
        Arc::clone(&events),
    )
    .unwrap();
    let address = listener.address();
    assert!(matches!(
        Listener::bind(address, 1, dispatcher()),
        Err(error) if error.kind() == io::ErrorKind::AddrInUse
    ));
    let mut upgraded = connect(address);
    assert_upgrade(&upgrade(&mut upgraded, ""));
    assert_eq!(
        subscribe(&mut upgraded, json!(["newPendingTransactions"])),
        "0x1"
    );
    let mut unfinished = connect(address);
    unfinished
        .get_mut()
        .write_all(b"GET / HTTP/1.1\r\n")
        .unwrap();

    listener.stop();
    listener.stop();
    assert!(!events.has_subscribers(&[subscriptions::Topic::PendingTransactions]));
    for mut socket in [upgraded, unfinished] {
        let closed = socket.read(&mut [0; 1]);
        assert!(
            matches!(closed, Ok(0))
                || matches!(closed, Err(error) if error.kind() == io::ErrorKind::ConnectionReset)
        );
    }
    assert!(StdStream::connect_timeout(&address, TIMEOUT).is_err());

    let restarted =
        Listener::bind_with_events(address, 1, dispatcher(), None, Arc::clone(&events)).unwrap();
    let mut socket = connect(restarted.address());
    assert_upgrade(&upgrade(&mut socket, ""));
    send(&mut socket, 0x81, CALL);
    assert_eq!(receive(&mut socket), (0x81, REPLY.to_vec()));
    assert_eq!(
        subscribe(&mut socket, json!(["newPendingTransactions"])),
        "0x1"
    );
    events.observe_pending_transaction([0x55; 32]);
    assert_eq!(
        notification(&mut socket, "0x1"),
        format!("0x{}", "55".repeat(32))
    );
}

#[test]
fn websocket_subscription_requests_match_legacy_validation_and_ids() {
    let listener = Listener::bind(LOCAL.parse().unwrap(), 1, dispatcher()).unwrap();
    let mut socket = connect(listener.address());
    assert_upgrade(&upgrade(&mut socket, ""));

    for (request, expected) in [
        (
            json!({"method":"eth_subscribe","params":["newHeads"]}),
            json!({"id":0,"jsonrpc":"2.0","result":"0x1"}),
        ),
        (
            json!({"id":2,"jsonrpc":"1.0","method":"eth_subscribe","params":["newDagBlocks",1]}),
            json!({"id":2,"jsonrpc":"2.0","result":"0x2"}),
        ),
        (
            json!({"id":3,"method":"eth_subscribe","params":["newPbftBlocks","true"]}),
            internal(3, "Value is not convertible to bool."),
        ),
        (
            json!({"id":4,"method":"eth_subscribe","params":["unsupported"]}),
            internal(4, "Unknown subscription type: unsupported"),
        ),
        (
            json!({"id":5,"method":"eth_subscribe","params":{"topic":"newHeads"}}),
            internal(
                5,
                "in Json::Value::operator[](ArrayIndex)const: requires arrayValue",
            ),
        ),
        (
            json!({"id":6,"method":"eth_subscribe","params":"newHeads"}),
            json!({"id":6,"jsonrpc":"2.0","result":"0x6"}),
        ),
        (
            json!({"id":7,"method":"eth_subscribe","params":["logs",{"topics":[null,null,null,null,null]}]}),
            internal(
                7,
                "Exception -32602 : INVALID_PARAMS: Invalid method parameters (invalid name and/or type) recognised: only up to four topic slots may be specified",
            ),
        ),
        (
            json!({"id":8,"method":"eth_subscribe","params":["logs",false]}),
            internal(
                8,
                "in Json::Value::find(begin, end): requires objectValue or nullValue",
            ),
        ),
        (
            json!([{"id":9,"jsonrpc":"2.0","method":"eth_subscribe","params":["newHeads"]}]),
            json!([{"id":9,"jsonrpc":"2.0","error":{"code":-32601,"message":"METHOD_NOT_FOUND: The method being requested is not available on this server"}}]),
        ),
        (
            json!({"id":10,"method":"eth_unsubscribe","params":["0x100000002suffix"]}),
            json!({"id":10,"jsonrpc":"2.0","result":"0x1"}),
        ),
        (
            json!({"id":11,"method":"eth_unsubscribe","params":[2]}),
            json!({"id":11,"jsonrpc":"2.0","result":"0x0"}),
        ),
        (
            json!({"id":12,"method":"eth_unsubscribe","params":["garbage"]}),
            internal(12, "stoull"),
        ),
        (
            json!({"id":13,"method":"eth_unsubscribe","params":[-1]}),
            internal(13, "LargestInt out of UInt64 range"),
        ),
        (
            json!({"id":14,"method":"eth_unsubscribe","params":[]}),
            json!({"id":14,"jsonrpc":"2.0"}),
        ),
    ] {
        assert_eq!(call(&mut socket, request), expected);
    }
}

#[test]
fn websocket_subscriptions_deliver_in_order_and_isolate_clients() {
    use events::Observation;
    use subscriptions::Topic;

    let events = Arc::new(Events::default());
    let listener = Listener::bind_with_events(
        LOCAL.parse().unwrap(),
        2,
        dispatcher(),
        None,
        Arc::clone(&events),
    )
    .unwrap();
    let mut first = connect(listener.address());
    let mut second = connect(listener.address());
    assert_upgrade(&upgrade(&mut first, ""));
    assert_upgrade(&upgrade(&mut second, ""));

    let address = format!("0x{}", "12".repeat(20));
    let topic = format!("0x{}", "34".repeat(32));
    let options = [
        json!(["newHeads"]),
        json!(["logs", {"address": address, "topics": [[null, topic]]}]),
        json!(["logs", {"address": format!("0x{}", "56".repeat(20))}]),
        json!(["newDagBlocksFinalized"]),
        json!(["newPbftBlocks"]),
        json!(["newPbftBlocks", true]),
        json!(["newDagBlocks"]),
        json!(["newDagBlocks", true]),
        json!(["newPillarBlockData"]),
        json!(["newPillarBlockData", true]),
        json!(["newPendingTransactions"]),
    ];
    for (index, params) in options.into_iter().enumerate() {
        assert_eq!(subscribe(&mut first, params), format!("0x{:x}", index + 1));
    }
    assert_eq!(
        subscribe(&mut second, json!(["newPendingTransactions"])),
        "0x1"
    );

    let log_hash = format!("0x{}", "78".repeat(32));
    let logs = sample_logs();
    let head = json!({"number":"0x3","transactions":[log_hash]});
    let pivot = json!({"block":"0xd","period":"0x3"});
    let pbft = json!({"block_hash":"0xb","schedule":{"dag_blocks_order":["0xd"]}});
    let dag = json!({"hash":"0xd","transactions":[log_hash]});
    let pillar = json!({"pillar_block":{"hash":"0xa"}});
    let pillar_signed =
        json!({"pillar_block":{"hash":"0xa"},"signatures":[{"r":"0x1","vs":"0x2"}]});
    events.publish([
        Observation::basic(Topic::Heads, head.clone()),
        Observation::logs(logs),
        Observation::basic(Topic::FinalizedDagBlocks, pivot.clone()),
        Observation::with_details(Topic::PbftBlocks, json!("0xb"), pbft.clone()),
        Observation::with_details(Topic::DagBlocks, json!("0xd"), dag.clone()),
        Observation::with_details(Topic::PillarBlocks, pillar.clone(), pillar_signed.clone()),
    ]);
    events.observe_pending_transaction([0x78; 32]);

    assert_eq!(notification(&mut first, "0x1"), head);
    assert_eq!(
        notification(&mut first, "0x2"),
        json!({
            "address": address,
            "topics": [topic],
            "data": "0x0102",
            "blockNumber": "0x3",
            "blockHash": format!("0x{}", "56".repeat(32)),
            "transactionHash": log_hash,
            "transactionIndex": "0x0",
            "logIndex": "0x0",
            "removed": false
        })
    );
    assert_eq!(notification(&mut first, "0x4"), pivot);
    assert_eq!(notification(&mut first, "0x5"), "0xb");
    assert_eq!(notification(&mut first, "0x6"), pbft);
    assert_eq!(notification(&mut first, "0x7"), "0xd");
    assert_eq!(notification(&mut first, "0x8"), dag);
    assert_eq!(notification(&mut first, "0x9"), pillar);
    assert_eq!(notification(&mut first, "0xa"), pillar_signed);
    assert_eq!(notification(&mut first, "0xb"), log_hash);
    assert_eq!(notification(&mut second, "0x1"), log_hash);

    assert_eq!(
        call(
            &mut second,
            json!({"method":"eth_unsubscribe","params":["0x1"],"id":"x"})
        )["result"],
        "0x1"
    );
    events.observe_pending_transaction([0x78; 32]);
    assert_eq!(notification(&mut first, "0xb"), log_hash);
    assert_eq!(
        call(
            &mut second,
            json!({"method":"eth_unsubscribe","params":["0x1"],"id":"x"})
        )["result"],
        "0x0"
    );

    drop(first);
    drop(second);
    let deadline = Instant::now() + TIMEOUT;
    while events.has_subscribers(&[Topic::Heads, Topic::PendingTransactions]) {
        assert!(
            Instant::now() < deadline,
            "subscriptions remained after disconnect"
        );
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn websocket_subscription_queue_disconnects_only_the_lagging_session() {
    let events = Events::default();
    let mut slow = events.attach();
    let mut fast = events.attach();
    for session in [&slow, &fast] {
        let response =
            session.handle(&json!({"method":"eth_subscribe","params":["newPendingTransactions"]}));
        assert_eq!(response.unwrap()["result"], "0x1");
    }
    for index in 0..=64 {
        events.observe_pending_transaction([index; 32]);
        let delivery = fast.notifications.try_recv().unwrap();
        assert_eq!(delivery.id, 1);
        assert_eq!(*delivery.result, format!("0x{}", hex::encode([index; 32])));
    }
    assert_eq!(slow.notifications.len(), 64);
    assert_eq!(slow.lagged.try_recv(), Ok(()));
    assert!(fast.lagged.try_recv().is_err());
}

fn call(socket: &mut BufReader<StdStream>, request: Value) -> Value {
    send(socket, 0x81, request.to_string().as_bytes());
    let (kind, response) = receive(socket);
    assert_eq!(kind, 0x81);
    serde_json::from_slice(&response).unwrap()
}

fn subscribe(socket: &mut BufReader<StdStream>, params: Value) -> String {
    let result = call(
        socket,
        json!({"jsonrpc":"2.0","id":"sub","method":"eth_subscribe","params":params}),
    );
    assert_eq!(result["id"], "sub");
    result["result"].as_str().unwrap().to_string()
}

fn notification(socket: &mut BufReader<StdStream>, id: &str) -> Value {
    let (kind, response) = receive(socket);
    assert_eq!(kind, 0x81);
    let mut response: Value = serde_json::from_slice(&response).unwrap();
    assert_eq!(response["jsonrpc"], "2.0");
    assert_eq!(response["method"], "eth_subscription");
    assert_eq!(response["params"]["subscription"], id);
    response["params"]["result"].take()
}

fn internal(id: u8, message: &str) -> Value {
    json!({"id":id,"jsonrpc":"2.0","error":{"code":-32603,"message":message}})
}

fn sample_logs() -> crate::rpc::filters::FinalizedLogs {
    use rlp::RlpStream;
    use rustaxa_consensus::TransactionReceiptView;

    let mut receipt = RlpStream::new_list(5);
    receipt.append(&1u8);
    receipt.append(&21_000u64);
    receipt.append(&21_000u64);
    receipt.begin_list(1);
    receipt.begin_list(3);
    receipt.append(&[0x12u8; 20].as_slice());
    receipt.begin_list(1);
    receipt.append(&[0x34u8; 32].as_slice());
    receipt.append(&[1u8, 2].as_slice());
    receipt.append_empty_data();
    crate::rpc::filters::FinalizedLogs::decode(
        vec![TransactionReceiptView {
            found: true,
            transaction_hash: [0x78; 32],
            receipt_rlp: receipt.out().to_vec(),
            block_number: 3,
            block_hash_found: true,
            block_hash: [0x56; 32],
            ..Default::default()
        }],
        3,
        Some([0x56; 32]),
    )
    .unwrap()
}
