//! Compare one funded precompile result with the pinned Go observation.

use rustaxa_evm::contracts::{NativeInvocationResult, NativePortError, NativeStatus};
use serde_json::Value;

pub fn assert_go_result(row: &Value, result: Result<NativeInvocationResult, NativePortError>) {
    let name = row["name"].as_str().unwrap();
    if row
        .get("panic")
        .and_then(Value::as_str)
        .is_some_and(|text| !text.is_empty())
    {
        assert!(
            matches!(result, Err(NativePortError::Infrastructure(_))),
            "{name}: {result:?}"
        );
        return;
    }
    let NativeInvocationResult::Completed(outcome) = result.unwrap() else {
        panic!("{name}: expected funded completion");
    };
    let expected_error = row["error"].as_str().unwrap();
    match outcome.status {
        NativeStatus::Success => assert_eq!(expected_error, "", "{name}"),
        NativeStatus::ContractFailure(failure) => {
            assert!(!expected_error.is_empty(), "{name}");
            assert_eq!(failure.error, expected_error, "{name}");
        }
    }
    assert_eq!(
        outcome.output,
        hex::decode(row["output"].as_str().unwrap()).unwrap(),
        "{name}"
    );
    assert_eq!(
        outcome.gas_used.as_u64(),
        row["required_gas"].as_u64().unwrap(),
        "{name}"
    );
    assert!(
        outcome.account_mutations.is_empty()
            && outcome.raw_mutations.is_empty()
            && outcome.logs.is_empty(),
        "{name}"
    );
}
