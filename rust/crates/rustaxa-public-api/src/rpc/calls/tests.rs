use std::cell::Cell;

use rustaxa_consensus::transaction::manager::TransactionManagerVerifyTransactionStatus;
use rustaxa_consensus::PublicTransactionSubmissionReport;
use serde_json::json;

use super::*;

#[test]
fn calls_preserve_value_and_failure_shapes() {
    assert_eq!(
        call_response(FinalChainCallOutcome {
            code_retval: vec![0, 1, 2, 3],
            ..Default::default()
        })
        .unwrap(),
        "0x00010203"
    );
    assert!(matches!(
        call_response(FinalChainCallOutcome {
            code_err: "execution reverted".into(),
            code_retval: vec![0xde, 0xad, 0xbe, 0xef],
            ..Default::default()
        }),
        Err(Error::Procedure { code: 3, message, data })
            if message == "execution reverted" && data == "0xdeadbeef"
    ));
    assert!(matches!(
        call_response(FinalChainCallOutcome {
            consensus_err: "intrinsic gas too low".into(),
            code_err: "unused".into(),
            ..Default::default()
        }),
        Err(Error::Procedure { code: 0, message, data })
            if message == "intrinsic gas too low" && data.is_null()
    ));
}

#[test]
fn calls_parse_legacy_transaction_fields_in_order() {
    let input = json!({
        "to": "0x",
        "value": "010",
        "gas": "10",
        "gasPrice": "0x1",
        "data": "123",
        "input": "0x0000",
        "code": "0x1234",
        "nonce": "0x999"
    });
    let request = transaction_request(&input, 30_000_000).unwrap();
    assert_eq!(request.sender, [0; 20]);
    assert_eq!(request.receiver, None);
    assert_eq!(request.gas_limit.as_u64(), 10);
    assert_eq!(request.value.as_u256(), U256::from(8));
    assert_eq!(request.gas_price.as_u256(), U256::from(1));
    assert_eq!(request.input, [0x12, 0x34]);

    let invalid = json!({"data": "0xgg", "code": "0x1234"});
    assert!(matches!(
        transaction_request(&invalid, 30_000_000),
        Err(Error::Internal(message)) if message == "Cannot intepret '0xgg' as bytes; must be 0x-prefixed hex or decimal."
    ));
    let fallback = json!({"data": null, "input":"123", "gas":[], "nonce": []});
    let request = transaction_request(&fallback, 30_000_000).unwrap();
    assert_eq!(request.gas_limit.as_u64(), 30_000_000);
    assert_eq!(request.input, [1, 0x23]);
}

#[test]
fn estimate_search_uses_legacy_upper_bound() {
    let request = transaction_request(&Value::Null, 30_000_000).unwrap();
    let result = estimate_gas(request.clone(), |attempt| {
        Ok(FinalChainCallOutcome {
            gas_used: 21_000.into(),
            ..if attempt.gas_limit.as_u64() < 22_000 {
                FinalChainCallOutcome {
                    code_err: "out of gas".into(),
                    ..Default::default()
                }
            } else {
                FinalChainCallOutcome::default()
            }
        })
    })
    .unwrap();
    assert!((22_000..=23_100).contains(&result));

    assert!(matches!(
        estimate_gas(request, |_| Ok(FinalChainCallOutcome {
            code_err: "execution reverted".into(),
            code_retval: vec![0xde],
            ..Default::default()
        })),
        Err(Error::Internal(message)) if message == "execution reverted"
    ));
}

#[test]
fn estimate_signature_requires_array_and_accepts_optional_prefix() {
    let mut dispatcher = Dispatcher::new();
    dispatcher.register_method_with_optional_parameters(
        "estimate",
        &[ParameterType::Object, ParameterType::Any],
        |args| Ok(json!(args.len())),
    );

    for (params, count) in [("[]", 0), ("[{}]", 1), ("[{},null]", 2)] {
        let reply = dispatcher.dispatch(&format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"estimate","params":{params}}}"#
        ));
        assert_eq!(
            serde_json::from_str::<Value>(&reply).unwrap()["result"],
            count
        );
    }
    for params in ["null", "{}", "[null]", "[{},null,null]"] {
        let reply = dispatcher.dispatch(&format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"estimate","params":{params}}}"#
        ));
        assert_eq!(
            serde_json::from_str::<Value>(&reply).unwrap()["error"]["code"],
            -32602
        );
    }
}

#[test]
fn submission_observes_only_the_effect_selected_by_the_owner() {
    // Canonical signed transfer from the baseline probe.
    let raw = concat!(
        "0xf8650c843b9aca0182520894111111111111111111111111111111111111111101808206ba",
        "a0c95ae9c96c6e15aeedbeb15be6e69b84334452b6cc9e26af3ff2cef06a6924f9",
        "a057d82c159461e9f8ff765444c87449c5a918be325d2dc3a1b9213bc591dce664"
    );
    let expected_hash = "0x739ab48581f801a320a12047b044176fe913339270f21da3e22dd3334ef21235";
    let observations = Cell::new(0);
    let observe = |hash: [u8; 32]| {
        assert_eq!(hex_data(&hash), expected_hash);
        observations.set(observations.get() + 1);
    };
    let report = |encoded: Vec<u8>, accepted| {
        let envelope = rustaxa_types::LegacyTransactionEnvelope::decode(&encoded)?;
        Ok(PublicTransactionSubmissionReport {
            transaction_hash: envelope.hash,
            accepted,
            message: "Transaction already in transactions pool".into(),
            verification_status: TransactionManagerVerifyTransactionStatus::Accepted,
            queue_status: None,
            transaction_observed: accepted,
        })
    };

    assert_eq!(
        submission::submit(raw, |encoded| report(encoded, true), &observe).unwrap(),
        expected_hash
    );
    assert!(matches!(
        submission::submit(raw, |encoded| report(encoded, false), &observe),
        Err(Error::Internal(message))
            if message == format!("Transaction is rejected.\nRLP: {raw}\nReason: Transaction already in transactions pool")
    ));
    assert_eq!(observations.get(), 1);

    for (raw, expected) in [
        ("0x", "InvalidEncodingSize"),
        ("0xc0", "InvalidEncodingSize"),
        ("0x01", "InvalidEncodingSize"),
        ("0xc1ff", "BadRLP"),
        ("0xca808080808080808080ff", "BadRLP"),
        ("0xgg", "Cannot intepret"),
        ("123", "OversizeRLP"),
        ("0xf8", "BadRLP"),
    ] {
        assert!(matches!(
            submission::submit(raw, |_| panic!("invalid RLP must not reach admission"), &observe),
            Err(Error::Internal(message)) if message.contains(expected)
        ));
    }
}
