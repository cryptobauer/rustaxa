//! Duration observations for applied native effects and failures.

use super::*;

#[test]
fn native_application_observations_bind_actual_order_and_mutations() {
    use rustaxa_evm::journal::{duration_journal_arm, duration_journal_take};
    duration_journal_arm(1_048_576).unwrap();
    let mut journal = ExecutionJournal::new(Prior);
    let invocation = request(EXISTING, 100);
    let mut result = outcome();
    result
        .account_mutations
        .push(NativeOrdinaryAccountMutation::Nonce {
            address: EXISTING,
            expected_exists: true,
            expected: FinalChainNonce::from(1_u64),
            replacement: FinalChainNonce::from(2_u64),
        });
    result.raw_mutations.push(NativeRawMutation {
        address: EXISTING,
        key: KEY,
        expected: ConcreteRead::Present(vec![0x80]),
        operation: put(&[7]),
    });
    result.raw_mutations.push(NativeRawMutation {
        address: EXISTING,
        key: KEY,
        expected: ConcreteRead::Present(vec![7]),
        operation: put(&[7]),
    });
    invoke_native(&mut journal, &mut port(result), &invocation).unwrap();
    let events = duration_journal_take().unwrap();
    let mut identity = u64::from(invocation.id.transaction.as_u32())
        .to_be_bytes()
        .to_vec();
    identity.extend_from_slice(&invocation.id.sequence.to_be_bytes());
    identity.extend_from_slice(&invocation.depth.to_be_bytes());
    let markers = events
        .iter()
        .enumerate()
        .filter(|(_, event)| event.kind.starts_with("native_apply_"))
        .collect::<Vec<_>>();
    assert_eq!(markers.len(), 6);
    for (position, pair) in markers.as_chunks::<2>().0.iter().enumerate() {
        let (begin_index, begin) = pair[0];
        let (end_index, end) = pair[1];
        let raw = position > 0;
        assert_eq!(
            begin.kind,
            if raw {
                "native_apply_raw_begin"
            } else {
                "native_apply_account_begin"
            }
        );
        assert_eq!(
            end.kind,
            if raw {
                "native_apply_raw_end"
            } else {
                "native_apply_account_end"
            }
        );
        assert_eq!(begin.address, EXISTING);
        assert_eq!(begin.key, if raw { KEY.0.to_vec() } else { Vec::new() });
        assert_eq!(begin.value, end.value);
        assert_eq!(begin.value[0], 1);
        assert_eq!(&begin.value[1..19], identity);
        assert_eq!(
            u64::from_be_bytes(begin.value[19..27].try_into().unwrap()),
            if raw { (position - 1) as u64 } else { 0 }
        );
        let applied = &events[end_index - 1];
        assert_eq!(
            applied.kind,
            if raw {
                "applied_raw"
            } else {
                "applied_account"
            }
        );
        assert_eq!(applied.address, begin.address);
        assert_eq!(applied.key, begin.key);
        assert_eq!(applied.value, begin.value[27..]);
        assert!(begin_index < end_index);
        assert!(
            events[begin_index + 1..end_index]
                .iter()
                .any(|event| event.kind == "read_account")
        );
        if raw {
            assert!(
                events[begin_index + 1..end_index]
                    .iter()
                    .any(|event| event.kind == "read_raw_present")
            );
            assert!(
                events[begin_index + 1..end_index]
                    .iter()
                    .any(|event| event.kind == "raw_write" && event.value == [7])
            );
        }
    }
    assert_eq!(
        journal.account(EXISTING).unwrap().nonce,
        FinalChainNonce::from(2_u64)
    );
    assert_eq!(
        journal.raw_storage(EXISTING, KEY).unwrap(),
        ConcreteRead::Present(vec![7])
    );
}

#[test]
fn native_application_failure_retains_begin_without_success_terminal() {
    use rustaxa_evm::journal::{duration_journal_arm, duration_journal_take};
    duration_journal_arm(1_048_576).unwrap();
    let mut journal = ExecutionJournal::new(Prior);
    let mut result = outcome();
    result.raw_mutations.push(NativeRawMutation {
        address: EXISTING,
        key: KEY,
        expected: ConcreteRead::Absent,
        operation: put(&[7]),
    });
    assert!(matches!(
        invoke_native(&mut journal, &mut port(result), &request(EXISTING, 100)),
        Err(NativeAdapterError::RawExpectation { .. })
    ));
    let events = duration_journal_take().unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == "native_apply_raw_begin")
            .count(),
        1
    );
    assert!(!events.iter().any(|event| matches!(
        event.kind,
        "native_apply_raw_end" | "applied_raw" | "raw_write"
    )));
    assert!(
        events
            .iter()
            .any(|event| event.kind == "read_raw_present" && event.value == [0x80])
    );
    assert_eq!(events.last().unwrap().kind, "native_end");
}

#[test]
fn native_application_account_ordinals_and_partial_failure_are_actual() {
    use rustaxa_evm::journal::{duration_journal_arm, duration_journal_take};
    for wrong_second_expectation in [false, true] {
        duration_journal_arm(1_048_576).unwrap();
        let mut journal = ExecutionJournal::new(Prior);
        let mut result = outcome();
        result.account_mutations = vec![
            NativeOrdinaryAccountMutation::Nonce {
                address: EXISTING,
                expected_exists: true,
                expected: FinalChainNonce::from(1_u64),
                replacement: FinalChainNonce::from(2_u64),
            },
            NativeOrdinaryAccountMutation::Nonce {
                address: EXISTING,
                expected_exists: true,
                expected: FinalChainNonce::from(if wrong_second_expectation {
                    1_u64
                } else {
                    2_u64
                }),
                replacement: FinalChainNonce::from(3_u64),
            },
        ];
        result.raw_mutations.push(NativeRawMutation {
            address: EXISTING,
            key: KEY,
            expected: ConcreteRead::Present(vec![0x80]),
            operation: put(&[7]),
        });
        let completed = invoke_native(&mut journal, &mut port(result), &request(EXISTING, 100));
        let events = duration_journal_take().unwrap();
        let begins = events
            .iter()
            .filter(|event| event.kind == "native_apply_account_begin")
            .collect::<Vec<_>>();
        let ends = events
            .iter()
            .filter(|event| event.kind == "native_apply_account_end")
            .collect::<Vec<_>>();
        assert_eq!(begins.len(), 2);
        assert_eq!(
            u64::from_be_bytes(begins[0].value[19..27].try_into().unwrap()),
            0
        );
        assert_eq!(
            u64::from_be_bytes(begins[1].value[19..27].try_into().unwrap()),
            1
        );
        if wrong_second_expectation {
            assert!(matches!(
                completed,
                Err(NativeAdapterError::Journal(
                    JournalError::NativeExpectation { .. }
                ))
            ));
            assert_eq!(ends.len(), 1);
            assert_eq!(
                events
                    .iter()
                    .filter(|event| event.kind == "applied_account")
                    .count(),
                1
            );
            assert!(
                !events
                    .iter()
                    .any(|event| event.kind.starts_with("native_apply_raw_")
                        || event.kind == "raw_write")
            );
            assert_eq!(
                journal.account(EXISTING).unwrap().nonce,
                FinalChainNonce::from(2_u64)
            );
            assert_eq!(
                journal.raw_storage(EXISTING, KEY).unwrap(),
                ConcreteRead::Present(vec![0x80])
            );
        } else {
            completed.unwrap();
            assert_eq!(ends.len(), 2);
            assert_eq!(ends[0].value, begins[0].value);
            assert_eq!(ends[1].value, begins[1].value);
            assert_eq!(
                events
                    .iter()
                    .filter(|event| event.kind == "native_apply_raw_end")
                    .count(),
                1
            );
            assert_eq!(
                journal.account(EXISTING).unwrap().nonce,
                FinalChainNonce::from(3_u64)
            );
            assert_eq!(
                journal.raw_storage(EXISTING, KEY).unwrap(),
                ConcreteRead::Present(vec![7])
            );
        }
        assert_eq!(events.last().unwrap().kind, "native_end");
    }
}

#[test]
fn native_outcome_status_observes_success_failure_and_insufficient_gas() {
    use rustaxa_evm::journal::{duration_journal_arm, duration_journal_take};
    for tag in 0_u8..=2 {
        duration_journal_arm(1_048_576).unwrap();
        let mut journal = ExecutionJournal::new(Prior);
        let invocation = request(EXISTING, if tag == 2 { 9 } else { 100 });
        let mut result = outcome();
        if tag == 1 {
            result.status = NativeStatus::ContractFailure(NativeContractFailure {
                error: String::new(),
            });
        }
        let mut native_port = port(result);
        if tag == 2 {
            native_port.result = Some(NativeInvocationResult::InsufficientGas {
                required_gas: 10_u64.into(),
            });
        }
        let completed = invoke_native(&mut journal, &mut native_port, &invocation).unwrap();
        let events = duration_journal_take().unwrap();
        let statuses = events
            .iter()
            .enumerate()
            .filter(|(_, event)| event.kind == "outcome_status")
            .collect::<Vec<_>>();
        if tag == 2 {
            assert!(statuses.is_empty());
            assert!(
                events
                    .iter()
                    .any(|event| event.kind == "outcome_insufficient_gas")
            );
            assert_eq!(
                completed.status,
                CodeExecutionStatus::Failure(CodeExecutionError::OutOfGas)
            );
        } else {
            assert_eq!(statuses.len(), 1);
            let (index, status) = statuses[0];
            let mut identity = u64::from(invocation.id.transaction.as_u32())
                .to_be_bytes()
                .to_vec();
            identity.extend_from_slice(&invocation.id.sequence.to_be_bytes());
            identity.extend_from_slice(&invocation.depth.to_be_bytes());
            assert_eq!(status.address, [0; 20]);
            assert_eq!(status.key, identity);
            assert_eq!(status.value, [1, tag]);
            assert_eq!(events[index - 1].kind, "outcome_begin");
            assert_eq!(completed.status == CodeExecutionStatus::Success, tag == 0);
        }
    }
}
