use serde_json::json;

use crate::rpc::{Dispatcher, Error};

use super::trace::Options;

#[test]
fn diagnostics_are_absent_until_the_node_registers_them() {
    let dispatcher = Dispatcher::new();
    for method in [
        "trace_call",
        "debug_getPreviousBlockCertVotes",
        "get_sortition_change",
    ] {
        let request = json!({"jsonrpc": "2.0", "method": method, "params": [], "id": 5});
        let response = dispatcher.dispatch(&request.to_string());
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&response).unwrap()["error"]["code"],
            -32601,
        );
    }
}

#[test]
fn trace_options_validate_empty_arrays_and_ignore_state_diff() {
    assert!(matches!(
        Options::parse(&json!([])),
        Err(Error::Internal(_))
    ));
    let options = Options::parse(&json!(["stateDiff", "vmTrace"])).unwrap();
    assert!(options.vm_trace);
    assert!(!options.trace);
}
