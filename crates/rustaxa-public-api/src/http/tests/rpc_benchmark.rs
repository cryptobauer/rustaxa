use crate::http::REQUEST_LIMIT;
use crate::metrics::delivery::RpcItems;
use crate::rpc::Dispatcher;
use rustaxa_types::validator_signals::rpc::thread_cpu_ns;
use serde_json::{Value, json};
use std::hint::black_box;
use std::time::Instant;

fn measure(
    dispatcher: &Dispatcher,
    name: &str,
    input: &str,
    expected: Value,
    requests: usize,
    items: usize,
) {
    let counts = RpcItems {
        success: items as u64,
        error: u64::from(items == 0),
    };
    let expected = expected.to_string();
    let run = || dispatcher.dispatch_http(black_box(input), None, true);
    let (reply, observation, _) = run();
    assert_eq!(reply, expected);
    assert_eq!(observation.unwrap().rpc_items, counts);

    let mut replies = Vec::with_capacity(requests);
    let mut wall_ns = 0_u128;
    let mut cpu_ns = 0_u64;
    for _ in 0..16 {
        let cpu = thread_cpu_ns().expect("RPC benchmark requires the Linux thread clock");
        let start = Instant::now();
        for _ in 0..requests {
            replies.push(run());
        }
        wall_ns += start.elapsed().as_nanos();
        cpu_ns += thread_cpu_ns().unwrap() - cpu;
        for (reply, observation, _) in replies.drain(..) {
            assert_eq!(reply, expected);
            assert_eq!(observation.unwrap().rpc_items, counts);
        }
    }
    let units = requests * 16;
    println!("STAGE rpc {name} {units} {wall_ns} {cpu_ns}");
    println!(
        "RPC {name} input_bytes={} response_bytes={} successes={} errors={}",
        input.len() * units,
        expected.len() * units,
        items * units,
        counts.error * units as u64,
    );
}

#[test]
#[ignore = "release benchmark for HTTP JSON-RPC dispatch on Linux"]
fn rpc_dispatch_release() {
    let mut dispatcher = Dispatcher::new();
    dispatcher.register_eth_config(841, [0; 20]);
    dispatcher.register_net_version(841);
    let small = r#"{"id":1,"jsonrpc":"2.0","method":"eth_chainId"}"#;
    let result = json!({"id":1,"jsonrpc":"2.0","result":"0x349"});
    measure(&dispatcher, "single", small, result.clone(), 1024, 1);

    let mut batch = Vec::new();
    let mut results = Vec::new();
    for id in 0..128 {
        let (method, value) = if id % 2 == 0 {
            ("eth_chainId", "0x349")
        } else {
            ("net_version", "841")
        };
        batch.push(json!({"id":id,"jsonrpc":"2.0","method":method,"params":[]}));
        results.push(json!({"id":id,"jsonrpc":"2.0","result":value}));
    }
    let input = Value::Array(batch).to_string();
    let expected = Value::Array(results);
    measure(&dispatcher, "batch128", &input, expected, 8, 128);

    let empty = r#"{"id":"","jsonrpc":"2.0","method":"eth_chainId"}"#;
    let id = "x".repeat(REQUEST_LIMIT - empty.len());
    let input = json!({"id":id,"jsonrpc":"2.0","method":"eth_chainId"}).to_string();
    assert_eq!(input.len(), REQUEST_LIMIT);
    let expected = json!({"id":id,"jsonrpc":"2.0","result":"0x349"});
    measure(&dispatcher, "body_limit", &input, expected, 1, 1);

    let error = json!({
        "id": null,
        "jsonrpc": "2.0",
        "error": {
            "code": -32700,
            "message": "JSON_PARSE_ERROR: The JSON-Object is not JSON-Valid"
        }
    });
    measure(&dispatcher, "malformed", "{", error, 1024, 0);
    let recovered = dispatcher.dispatch_http(small, None, true).0;
    assert_eq!(recovered, result.to_string());
}
