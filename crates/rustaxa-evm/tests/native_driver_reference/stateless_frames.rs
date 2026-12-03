//! Stateless precompile activation and dispatch from CALL and CREATE.

use super::*;

#[test]
fn p256_routing_requires_cacti_and_rejects_consensus_overlap() {
    let target = rustaxa_evm::p256::P256_VERIFY_ADDRESS;
    for (cacti, all, consensus, expected) in [
        (
            false,
            vec![target],
            vec![],
            Some(ExecutionDriverError::NativeCallUnavailable { address: target }),
        ),
        (
            true,
            vec![target],
            vec![target],
            Some(ExecutionDriverError::NativeClassifierOverlap { address: target }),
        ),
        // Before activation an unregistered empty address is an ordinary call.
        (false, vec![], vec![], None),
    ] {
        let mut journal = journal_without_parent();
        let mut port = ScriptedPort::completed(NativeStatus::Success, vec![0xff]);
        let mut sequence = PeriodConsensusSequence::new(7_u64.into());
        let result = execute_top_level_call_with_native(
            &mut journal,
            &NoHistory,
            &AddressSet(all),
            &AddressSet(consensus),
            &mut port,
            &mut sequence,
            &block(),
            &transaction(target, ExecutionValue::default()),
            EnvelopeRules { cornus: true },
            ExecutionProfile::new(cacti),
        );
        if let Some(expected) = expected {
            assert_eq!(result, Err(expected));
        } else {
            let TransactionExecutionResult::Executed(result) = result.unwrap() else {
                panic!("ordinary call")
            };
            assert_eq!(result.status, CodeExecutionStatus::Success);
            assert!(result.output.is_empty());
        }
        assert!(port.invocations.lock().unwrap().is_empty());
        assert_eq!(sequence.next_sequence(), 0);
    }
}

#[test]
fn nested_p256_executes_each_call_kind_without_consensus_dispatch() {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../fixtures/p256/public.json")).unwrap();
    let row = fixture["p256"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "valid")
        .unwrap();
    let input = hex::decode(row["input"].as_str().unwrap()).unwrap();
    let expected = hex::decode(row["output"].as_str().unwrap()).unwrap();
    let target = rustaxa_evm::p256::P256_VERIFY_ADDRESS;
    for opcode in [0xf1_u8, 0xf2, 0xf4, 0xfa] {
        // Copy the actual Go signature input from code into memory, execute
        // the child, and return both its 32-byte output and CALL success flag.
        let mut code = vec![0x61, 0, 160, 0x61, 0, 0, 0x60, 0, 0x39];
        code.extend_from_slice(&[0x60, 32, 0x60, 0, 0x60, 160, 0x60, 0]);
        if opcode == 0xf1 || opcode == 0xf2 {
            code.extend_from_slice(&[0x60, 0]);
        }
        code.push(0x73);
        code.extend_from_slice(&target);
        code.extend_from_slice(&[
            0x61, 0x1a, 0xf4, opcode, 0x60, 32, 0x52, 0x60, 64, 0x60, 0, 0xf3,
        ]);
        let offset = u16::try_from(code.len()).unwrap().to_be_bytes();
        code[4..6].copy_from_slice(&offset);
        code.extend_from_slice(&input);
        let mut journal = journal_with_parent(code);
        let mut port = ScriptedPort::completed(NativeStatus::Success, vec![0xff]);
        let mut sequence = PeriodConsensusSequence::new(7_u64.into());
        let result = execute_top_level_call_with_native(
            &mut journal,
            &NoHistory,
            &AddressSet(vec![target]),
            &AddressSet(Vec::new()),
            &mut port,
            &mut sequence,
            &block(),
            &transaction(PARENT, ExecutionValue::default()),
            EnvelopeRules { cornus: true },
            ExecutionProfile::new(true),
        )
        .unwrap();
        let TransactionExecutionResult::Executed(result) = result else {
            panic!("parent admitted")
        };
        assert_eq!(
            result.status,
            CodeExecutionStatus::Success,
            "opcode {opcode:x}"
        );
        assert_eq!(
            &result.output[..32],
            expected.as_slice(),
            "opcode {opcode:x}"
        );
        assert_eq!(
            &result.output[32..],
            &[vec![0; 31], vec![1]].concat(),
            "opcode {opcode:x}"
        );
        assert!(port.invocations.lock().unwrap().is_empty());
        assert_eq!(sequence.next_sequence(), 0);
    }
}

#[test]
fn stateless_quote_underfunding_reverts_value_and_retains_action_gas() {
    let target = primitive_address(1);
    let mut tx = transaction(target, ExecutionValue::new(BigUint::from(7_u8)));
    tx.gas_limit = 23_999_u64.into();
    let mut journal = journal_without_parent();
    let mut port = ScriptedPort::completed(NativeStatus::Success, Vec::new());
    let mut sequence = PeriodConsensusSequence::new(7_u64.into());
    let result = execute_top_level_call_with_native(
        &mut journal,
        &NoHistory,
        &AddressSet(vec![target]),
        &AddressSet(Vec::new()),
        &mut port,
        &mut sequence,
        &block(),
        &tx,
        EnvelopeRules { cornus: true },
        ExecutionProfile::new(false),
    )
    .unwrap();
    let TransactionExecutionResult::Executed(result) = result else {
        panic!("must execute")
    };
    assert_eq!(
        result.status,
        CodeExecutionStatus::Failure(CodeExecutionError::OutOfGas)
    );
    assert_eq!(result.gas_used.as_u64(), 21_000);
    assert!(!journal.account(target).unwrap().exists);
    assert!(port.invocations.lock().unwrap().is_empty());
    assert_eq!(sequence.next_sequence(), 0);
    assert!(
        journal
            .settle_transaction()
            .unwrap()
            .native_invocations
            .is_empty()
    );
}

fn append_primitive_call(code: &mut Vec<u8>, target: [u8; 20], input_length: u8, gas: u16) {
    code.extend_from_slice(&[0x60, 0, 0x60, 0, 0x60, input_length, 0x60, 0, 0x60, 0, 0x73]);
    code.extend_from_slice(&target);
    code.push(0x61);
    code.extend_from_slice(&gas.to_be_bytes());
    code.push(0xf1);
}

#[test]
fn interleaved_stateless_calls_leave_consensus_sequence_contiguous_after_revert() {
    let mut gas_used = Vec::new();
    for funded in [false, true] {
        let mut code = hex::decode("604060005260016020526001604052600360a053600d60a153").unwrap();
        for (index, (address, length, gas)) in [
            (primitive_address(2), 0, 1000),
            (NATIVE, 0, 1000),
            (primitive_address(5), 162, if funded { 204 } else { 203 }),
            (NATIVE, 0, 1000),
        ]
        .into_iter()
        .enumerate()
        {
            append_primitive_call(&mut code, address, length, gas);
            code.push(0x61);
            code.extend_from_slice(&(192_u16 + 32 * index as u16).to_be_bytes());
            code.push(0x52);
        }
        code.extend_from_slice(&[0x60, 128, 0x60, 192, 0xfd]);
        let mut journal = journal_with_parent(code);
        let mut port = ScriptedPort::completed(NativeStatus::Success, Vec::new());
        let mut sequence = PeriodConsensusSequence::new(7_u64.into());
        let result = execute_top_level_call_with_native(
            &mut journal,
            &NoHistory,
            &AddressSet(vec![NATIVE, primitive_address(2), primitive_address(5)]),
            &AddressSet(vec![NATIVE]),
            &mut port,
            &mut sequence,
            &block(),
            &transaction(PARENT, ExecutionValue::default()),
            EnvelopeRules { cornus: true },
            ExecutionProfile::new(false),
        )
        .unwrap();
        let TransactionExecutionResult::Executed(result) = result else {
            panic!("must execute")
        };
        assert_eq!(
            result.status,
            CodeExecutionStatus::Failure(CodeExecutionError::Revert)
        );
        let mut expected = vec![0; 128];
        for index in [31, 63, 127] {
            expected[index] = 1;
        }
        expected[95] = u8::from(funded);
        assert_eq!(result.output, expected);
        gas_used.push(result.gas_used.as_u64());
        let calls = port.invocations.lock().unwrap();
        assert_eq!(
            calls
                .iter()
                .map(|call| call.id.sequence)
                .collect::<Vec<_>>(),
            vec![0, 1]
        );
        assert_eq!(sequence.next_sequence(), 2);
        let facts = journal.settle_transaction().unwrap().native_invocations;
        assert_eq!(facts.len(), 2);
        for (index, fact) in facts.iter().enumerate() {
            assert_eq!(fact.invocation, calls[index]);
            assert_eq!(
                fact.disposition,
                rustaxa_evm::contracts::ConsensusNativeDisposition::OuterFrameReverted
            );
        }
    }
    assert_eq!(gas_used[1] - gas_used[0], 204);
}

#[test]
fn stateless_overlap_is_rejected_and_default_entrypoint_stays_unavailable() {
    let target = primitive_address(2);
    let mut journal = journal_without_parent();
    let mut port = ScriptedPort::completed(NativeStatus::Success, Vec::new());
    let mut sequence = PeriodConsensusSequence::new(7_u64.into());
    assert_eq!(
        execute_top_level_call_with_native(
            &mut journal,
            &NoHistory,
            &AddressSet(vec![target]),
            &AddressSet(vec![target]),
            &mut port,
            &mut sequence,
            &block(),
            &transaction(target, ExecutionValue::default()),
            EnvelopeRules { cornus: true },
            ExecutionProfile::new(false)
        ),
        Err(ExecutionDriverError::NativeClassifierOverlap { address: target })
    );
    assert!(port.invocations.lock().unwrap().is_empty());
    assert_eq!(sequence.next_sequence(), 0);
    let mut journal = journal_without_parent();
    assert_eq!(
        rustaxa_evm::driver::execute_top_level_call(
            &mut journal,
            &NoHistory,
            &AddressSet(vec![target]),
            &block(),
            &transaction(target, ExecutionValue::default()),
            EnvelopeRules { cornus: true },
            ExecutionProfile::new(false)
        ),
        Err(ExecutionDriverError::NativeCallUnavailable { address: target })
    );
}

#[test]
fn stateless_calls_from_create_initcode_install_the_returned_code() {
    let target = primitive_address(4);
    let mut code = hex::decode("602a6000536001600160016000600073").unwrap();
    code.extend_from_slice(&target);
    code.extend_from_slice(&[0x61, 0x03, 0xe8, 0xf1, 0x50, 0x60, 1, 0x60, 1, 0xf3]);
    let mut tx = transaction(PARENT, ExecutionValue::default());
    tx.kind = ExecutionTransactionKind::Create;
    tx.receiver = None;
    tx.input = code;
    let mut journal = journal_without_parent();
    let mut port = ScriptedPort::completed(NativeStatus::Success, Vec::new());
    let mut sequence = PeriodConsensusSequence::new(7_u64.into());
    let result = execute_top_level_create_with_native(
        &mut journal,
        &NoHistory,
        &AddressSet(vec![target]),
        &AddressSet(Vec::new()),
        &mut port,
        &mut sequence,
        &block(),
        &tx,
        EnvelopeRules { cornus: true },
        ExecutionProfile::new(false),
    )
    .unwrap();
    let TransactionExecutionResult::Executed(result) = result else {
        panic!("must create")
    };
    assert_eq!(result.status, CodeExecutionStatus::Success);
    assert_eq!(result.output, vec![0x2a]);
    assert!(result.attempted_contract_address.is_some());
    assert!(port.invocations.lock().unwrap().is_empty());
    assert_eq!(sequence.next_sequence(), 0);
    let settled = journal.settle_transaction().unwrap();
    assert!(settled.native_invocations.is_empty());
    assert_eq!(settled.writes.code.len(), 1);
    assert_eq!(settled.writes.code[0].code, vec![0x2a]);
}

#[test]
fn stateless_funds_rejection_does_not_touch_callee_or_consensus_sequence() {
    let target = primitive_address(2);
    let mut journal = journal_with_parent(parent_call_then_stop(target, 1, false));
    let mut port = ScriptedPort::completed(NativeStatus::Success, Vec::new());
    let mut sequence = PeriodConsensusSequence::new(7_u64.into());
    let result = execute_top_level_call_with_native(
        &mut journal,
        &NoHistory,
        &AddressSet(vec![target]),
        &AddressSet(Vec::new()),
        &mut port,
        &mut sequence,
        &block(),
        &transaction(PARENT, ExecutionValue::default()),
        EnvelopeRules { cornus: true },
        ExecutionProfile::new(false),
    )
    .unwrap();
    let TransactionExecutionResult::Executed(result) = result else {
        panic!("must execute parent")
    };
    assert_eq!(result.status, CodeExecutionStatus::Success);
    assert!(!journal.account(target).unwrap().exists);
    assert!(port.invocations.lock().unwrap().is_empty());
    assert_eq!(sequence.next_sequence(), 0);
    assert!(
        journal
            .settle_transaction()
            .unwrap()
            .native_invocations
            .is_empty()
    );
}

#[test]
fn blake_activation_remains_owned_by_the_supplied_classifier() {
    let target = primitive_address(9);
    let mut journal = journal_without_parent();
    let mut port = ScriptedPort::completed(NativeStatus::Success, Vec::new());
    let mut sequence = PeriodConsensusSequence::new(7_u64.into());
    let result = execute_top_level_call_with_native(
        &mut journal,
        &NoHistory,
        &AddressSet(Vec::new()),
        &AddressSet(Vec::new()),
        &mut port,
        &mut sequence,
        &block(),
        &transaction(target, ExecutionValue::default()),
        EnvelopeRules { cornus: true },
        ExecutionProfile::new(false),
    )
    .unwrap();
    let TransactionExecutionResult::Executed(result) = result else {
        panic!("must execute")
    };
    // Without registry activation this is an empty ordinary account call.
    // Activated BLAKE2F instead rejects this empty input, as the curve corpus proves.
    assert_eq!(result.status, CodeExecutionStatus::Success);
    assert!(result.output.is_empty());
    assert_eq!(result.gas_used.as_u64(), 21_000);
    assert!(port.invocations.lock().unwrap().is_empty());
    assert_eq!(sequence.next_sequence(), 0);
}
