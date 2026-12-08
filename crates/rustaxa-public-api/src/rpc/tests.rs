use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value, json};

use super::{Dispatcher, Error, Outcome, RpcItems};

fn dispatch(dispatcher: &Dispatcher, request: &str) -> Value {
    serde_json::from_str(&dispatcher.dispatch(request)).unwrap()
}

fn register_head(dispatcher: &mut Dispatcher) {
    dispatcher.register_method("eth_blockNumber", &[], |_| Ok(json!("0x0")));
}

#[test]
fn observed_dispatch_preserves_replies_and_uses_registered_method_names() {
    let mut dispatcher = Dispatcher::new();
    register_head(&mut dispatcher);
    let known = r#"{"jsonrpc":"2.0","method":"eth_blockNumber","id":1}"#;
    let unknown = r#"{"jsonrpc":"2.0","method":"untrusted-method-value","id":2}"#;
    let batch = format!("[{known},{unknown}]");
    let error = Some(Outcome::RpcError);
    for (request, method, outcome, success, failures) in [
        (known, Some("eth_blockNumber"), None, 1, 0),
        (unknown, Some("unknown"), error, 0, 1),
        (&batch, Some("batch"), error, 1, 1),
        ("{", None, error, 0, 1),
    ] {
        let (reply, observation, _) = dispatcher.dispatch_http(request, None, true);
        let observation = observation.unwrap();
        assert_eq!(reply, dispatcher.dispatch(request));
        assert_eq!(observation.rpc_method, method);
        assert_eq!(observation.outcome, outcome);
        assert_eq!(
            observation.rpc_items,
            RpcItems {
                success,
                error: failures
            }
        );
    }
}

#[test]
fn dispatches_the_head_then_an_unknown_method_then_another_head() {
    let mut dispatcher = Dispatcher::new();
    register_head(&mut dispatcher);
    assert_eq!(
        dispatch(
            &dispatcher,
            r#"{"jsonrpc":"2.0","method":"eth_blockNumber","id":"head","params":[]}"#
        ),
        json!({"jsonrpc": "2.0", "result": "0x0", "id": "head"})
    );
    assert_eq!(
        dispatch(
            &dispatcher,
            r#"{"jsonrpc":"2.0","method":"unknown","id":2}"#
        ),
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "error": {
                "code": -32601,
                "message": "METHOD_NOT_FOUND: The method being requested is not available on this server",
            },
        })
    );
    assert_eq!(
        dispatch(
            &dispatcher,
            r#"{"jsonrpc":"2.0","method":"eth_blockNumber","id":null}"#
        ),
        json!({"jsonrpc": "2.0", "result": "0x0", "id": null})
    );
}

#[test]
fn preserves_batch_order_and_returns_errors_for_calls_without_ids() {
    let mut dispatcher = Dispatcher::new();
    register_head(&mut dispatcher);
    let response = dispatch(
        &dispatcher,
        r#"[
            {"jsonrpc":"2.0","method":"eth_blockNumber","id":3},
            null,
            {"jsonrpc":"2.0","method":"eth_blockNumber"},
            {"jsonrpc":"2.0","method":"unknown"},
            {"jsonrpc":"2.0","method":"eth_blockNumber","id":"last"}
        ]"#,
    );
    assert_eq!(response[0]["id"], 3);
    assert_eq!(response[1]["error"]["code"], -32600);
    assert_eq!(
        response[2],
        json!({
            "jsonrpc": "2.0",
            "id": null,
            "error": {
                "code": -32604,
                "message": "PROCEDURE_IS_METHOD: The requested notification is declared as a method",
            },
        })
    );
    assert_eq!(response[3]["error"]["code"], -32601);
    assert_eq!(response[4]["id"], "last");
    assert_eq!(dispatch(&dispatcher, "[]")["error"]["code"], -32600);
}

#[test]
fn validates_request_fields_and_preserves_supported_ids() {
    let mut dispatcher = Dispatcher::new();
    register_head(&mut dispatcher);
    for (request, code, id) in [
        ("{", -32700, Value::Null),
        ("42", -32600, Value::Null),
        (r#"{"method":"eth_blockNumber","id":7}"#, -32600, json!(7)),
        (
            r#"{"jsonrpc":"2.0","method":"eth_blockNumber","id":true}"#,
            -32600,
            Value::Null,
        ),
        (
            r#"{"jsonrpc":"2.0","method":"eth_blockNumber","id":1.5}"#,
            -32600,
            Value::Null,
        ),
        (
            r#"{"jsonrpc":"2.0","method":"eth_blockNumber","id":18446744073709551616}"#,
            -32600,
            Value::Null,
        ),
        (
            r#"{"jsonrpc":"2.0","method":"eth_blockNumber","id":7,"params":"bad"}"#,
            -32600,
            json!(7),
        ),
    ] {
        let response = dispatch(&dispatcher, request);
        assert_eq!(response["error"]["code"], code, "{request}");
        assert_eq!(response["id"], id, "{request}");
    }
    for (request, id) in [
        (
            r#"{"jsonrpc":"2.0","method":"eth_blockNumber","id":1.0,"params":{"ignored":true}}"#,
            json!(1.0),
        ),
        (
            r#"{"jsonrpc":"2.0","method":"eth_blockNumber","id":18446744073709551615,"params":[1]}"#,
            json!(u64::MAX),
        ),
    ] {
        assert_eq!(
            dispatch(&dispatcher, request),
            json!({"id": id, "jsonrpc": "2.0", "result": "0x0"}),
        );
    }
}

#[test]
fn accepts_comments_trailing_commas_and_suffixes_from_the_legacy_parser() {
    let mut dispatcher = Dispatcher::new();
    register_head(&mut dispatcher);
    assert_eq!(
        dispatch(
            &dispatcher,
            r#"/* request */ {"jsonrpc":"2.0","method":"eth_blockNumber","id": "//id",} suffix"#,
        ),
        json!({"id": "//id", "jsonrpc": "2.0", "result": "0x0"}),
    );
    assert_eq!(
        dispatch(
            &dispatcher,
            r#"[{"jsonrpc":"2.0","method":"eth_blockNumber","id":1},]"#
        ),
        json!([{"id": 1, "jsonrpc": "2.0", "result": "0x0"}]),
    );
    for input in ["[,]", "{,}", "[1,,]", "[1,/* gap */]"] {
        assert_eq!(
            dispatch(&dispatcher, input)["error"]["code"],
            -32700,
            "{input}"
        );
    }
}

#[test]
fn registers_configuration_methods_and_checks_uncle_arguments() {
    let mut dispatcher = Dispatcher::new();
    dispatcher.register_eth_config(841, [0x0a; 20]);
    dispatcher.register_net_version(841);
    dispatcher.register_modules(true, false);
    let address = format!("0x{}", "0a".repeat(20));
    for (method, params, expected) in [
        ("eth_protocolVersion", json!([]), json!("0x3f")),
        ("eth_chainId", json!(null), json!("0x349")),
        ("eth_accounts", json!([]), json!([address])),
        ("eth_coinbase", json!([]), json!(address)),
        ("net_version", json!([]), json!("841")),
        (
            "rpc_modules",
            json!([]),
            json!({"eth":"1.0","net":"1.0","taraxa":"1.0","test":"1.0"}),
        ),
        ("eth_getUncleCountByBlockHash", json!(["x"]), json!("0x0")),
        ("eth_getUncleCountByBlockNumber", json!(["x"]), json!("0x0")),
        (
            "eth_getUncleByBlockHashAndIndex",
            json!(["x", "y"]),
            Value::Null,
        ),
        (
            "eth_getUncleByBlockNumberAndIndex",
            json!(["x", "y"]),
            Value::Null,
        ),
    ] {
        let request = json!({"id": 1, "jsonrpc": "2.0", "method": method, "params": params});
        assert_eq!(
            dispatch(&dispatcher, &request.to_string()),
            json!({"id": 1, "jsonrpc": "2.0", "result": expected}),
            "{method}"
        );
    }
    for params in [
        json!(null),
        json!({}),
        json!([]),
        json!([8]),
        json!(["1", "2"]),
    ] {
        let request = json!({"id": 1, "jsonrpc": "2.0", "method": "eth_getUncleCountByBlockNumber", "params": params});
        assert_eq!(
            dispatch(&dispatcher, &request.to_string())["error"]["code"],
            -32602,
            "{params}"
        );
    }
}

#[test]
fn procedure_errors_stay_in_the_batch_and_owner_errors_stop_the_batch() {
    let mut dispatcher = Dispatcher::new();
    dispatcher.register_method("procedure_error", &[], |_| {
        Err(Error::Procedure {
            code: 0,
            message: "procedure error".to_owned(),
            data: Value::Null,
        })
    });
    dispatcher.register_method("owner_error", &[], |_| {
        Err(Error::Internal("owner error".to_owned()))
    });
    let calls = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&calls);
    dispatcher.register_method("count", &[], move |_| {
        Ok(json!(count.fetch_add(1, Ordering::Relaxed)))
    });

    assert_eq!(
        dispatch(
            &dispatcher,
            r#"[
            {"jsonrpc":"2.0","id":1,"method":"procedure_error"},
            {"jsonrpc":"2.0","id":2,"method":"count"}
        ]"#
        ),
        json!([
            {"jsonrpc":"2.0","id":1,"error":{"code":0,"message":"procedure error","data":null}},
            {"jsonrpc":"2.0","id":2,"result":0},
        ])
    );
    assert_eq!(
        dispatch(
            &dispatcher,
            r#"[
            {"jsonrpc":"2.0","id":1,"method":"owner_error"},
            {"jsonrpc":"2.0","id":2,"method":"count"}
        ]"#
        ),
        json!({"jsonrpc":"2.0","id":null,"error":{"code":-32603,"message":"owner error"}})
    );
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert_eq!(
        dispatch(
            &dispatcher,
            r#"{"jsonrpc":"2.0","id":"owner","method":"owner_error"}"#
        )["id"],
        "owner",
    );
}

#[test]
fn websocket_uses_shared_dispatch_and_returns_empty_text_for_parse_errors() {
    let mut dispatcher = Dispatcher::new();
    register_head(&mut dispatcher);
    let request = r#"[{"id":1,"jsonrpc":"2.0","method":"eth_blockNumber"}]"#;
    assert_eq!(
        dispatcher.dispatch_websocket(request),
        dispatcher.dispatch(request)
    );
    assert_eq!(dispatcher.dispatch_websocket("{"), "");
    assert_eq!(dispatch(&dispatcher, "{")["error"]["code"], -32700);
}

#[test]
fn http_dispatch_settles_admitted_rejected_and_preparse_disconnects() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{SocketAddr, TcpStream};
    use std::sync::{Mutex, mpsc};
    use std::time::{Duration, Instant};

    use rustaxa_types::validator_signals::rpc::{
        PRE_DISPATCH_END, RECEIPT_BATCH_SIZE, REPLY_COMPLETION, REPLY_OUTCOMES, RpcClass,
        SUBMIT_OUTCOMES, SUBMIT_PARSED, SUBMIT_UNFINISHED, SubmitOutcome,
    };

    fn connect(address: SocketAddr) -> TcpStream {
        let stream = TcpStream::connect(address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        stream
    }
    fn send(stream: &mut TcpStream, body: &str) {
        write!(
            stream,
            "POST / HTTP/1.1\r\nHost: localhost\r\nX-Rustaxa-Run-Id: 1172\r\nContent-Length: {}\r\n\r\n{}",
            body.len(), body
        ).unwrap();
    }
    fn reset(stream: TcpStream) {
        socket2::SockRef::from(&stream)
            .set_linger(Some(Duration::ZERO))
            .unwrap();
        drop(stream);
    }
    fn wait_for(predicate: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !predicate() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    let (admitted, admission) = mpsc::channel();
    let (released, release) = mpsc::channel();
    let release = Mutex::new(release);
    let mut dispatcher = Dispatcher::new();
    dispatcher.methods.insert(
        crate::rpc_http::signals::SUBMIT,
        super::Method {
            parameters: &[super::ParameterType::String],
            optional_parameters: false,
            handler: Box::new(move |args, decision| {
                if args[0] == "accepted" {
                    decision(SubmitOutcome::Accepted);
                    admitted.send(()).unwrap();
                    release
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(3))
                        .unwrap();
                    Ok(json!("admitted"))
                } else {
                    decision(SubmitOutcome::Rejected);
                    Err(Error::Internal("Rejected by fixture".into()))
                }
            }),
        },
    );
    dispatcher.register_method("eth_getTransactionReceipt", &[], |_| Ok(Value::Null));
    let listener = crate::rpc_http::bind(
        "127.0.0.1:0".parse().unwrap(),
        1,
        Arc::new(dispatcher),
        None,
    )
    .unwrap();

    let parsed = SUBMIT_PARSED.get(0);
    let accepted = SUBMIT_OUTCOMES.get(SubmitOutcome::Accepted as usize);
    let rejected = SUBMIT_OUTCOMES.get(SubmitOutcome::Rejected as usize);
    let failed = SUBMIT_OUTCOMES.get(SubmitOutcome::FailedBeforeDecision as usize);
    let reply_index = RpcClass::Submit as usize * 3;
    let reply_losses = || REPLY_OUTCOMES.get(reply_index + 1) + REPLY_OUTCOMES.get(reply_index + 2);

    let before_dispatch = || PRE_DISPATCH_END.get(1) + PRE_DISPATCH_END.get(2);
    let disconnected = before_dispatch();
    let mut client = BufReader::new(connect(listener.address()));
    client.get_mut().write_all(
        b"POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 80\r\nExpect: 100-continue\r\n\r\n",
    ).unwrap();
    let mut provisional = String::new();
    client.read_line(&mut provisional).unwrap();
    assert!(provisional.starts_with("HTTP/1.1 100 "));
    reset(client.into_inner());
    wait_for(|| before_dispatch() > disconnected);
    assert_eq!(SUBMIT_PARSED.get(0), parsed);

    let losses = reply_losses();
    let mut client = connect(listener.address());
    send(
        &mut client,
        r#"{"jsonrpc":"2.0","id":1,"method":"eth_sendRawTransaction","params":["accepted"]}"#,
    );
    admission.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(
        SUBMIT_OUTCOMES.get(SubmitOutcome::Accepted as usize),
        accepted + 1
    );
    reset(client);
    released.send(()).unwrap();
    wait_for(|| reply_losses() > losses);

    let mut client = connect(listener.address());
    send(
        &mut client,
        r#"{"jsonrpc":"2.0","id":2,"method":"eth_sendRawTransaction","params":["rejected"]}"#,
    );
    let mut response = String::new();
    client.read_to_string(&mut response).unwrap();
    assert!(response.contains("Rejected by fixture"));
    assert_eq!(
        SUBMIT_OUTCOMES.get(SubmitOutcome::Rejected as usize),
        rejected + 1
    );

    let mut client = connect(listener.address());
    send(
        &mut client,
        r#"{"jsonrpc":"2.0","id":3,"method":"eth_sendRawTransaction","params":[7]}"#,
    );
    response.clear();
    client.read_to_string(&mut response).unwrap();
    assert!(response.contains("INVALID_PARAMS"));
    assert_eq!(
        SUBMIT_OUTCOMES.get(SubmitOutcome::FailedBeforeDecision as usize),
        failed + 1
    );
    assert_eq!(SUBMIT_PARSED.get(0), parsed + 3);
    assert_eq!(SUBMIT_UNFINISHED.get(0), Some(0));

    let receipt_batches = RECEIPT_BATCH_SIZE.count(0);
    let receipt_replies = REPLY_COMPLETION.count(RpcClass::ReceiptBatch as usize);
    let mut client = connect(listener.address());
    send(
        &mut client,
        r#"[{"jsonrpc":"2.0","id":4,"method":"eth_getTransactionReceipt"},{"jsonrpc":"2.0","id":5,"method":"eth_getTransactionReceipt"}]"#,
    );
    response.clear();
    client.read_to_string(&mut response).unwrap();
    assert!(response.ends_with(
        r#"[{"id":4,"jsonrpc":"2.0","result":null},{"id":5,"jsonrpc":"2.0","result":null}]"#
    ));
    assert_eq!(RECEIPT_BATCH_SIZE.count(0), receipt_batches + 1);
    assert_eq!(
        REPLY_COMPLETION.count(RpcClass::ReceiptBatch as usize),
        receipt_replies + 1
    );
}
