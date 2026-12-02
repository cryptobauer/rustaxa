//! Receipt validation for native execution and journal account lifetimes.

use super::*;

#[test]
fn lifecycle_receipt_empty_transaction_and_stale_token_are_checked() {
    let mut first = ExecutionJournal::new(Prior);
    let expected_first = first.begin_lifecycle_receipt().unwrap();
    assert_eq!(
        first.begin_lifecycle_receipt(),
        Err(JournalError::InvalidLifecycleReceipt)
    );
    let first_receipt = first
        .settle_transaction()
        .unwrap()
        .lifecycle_receipt
        .unwrap();
    assert_eq!(
        first_receipt.events(),
        &[JournalLifecycleEvent::TransactionEnd { observations: 0 }]
    );
    validate_lifecycle_receipt_token(expected_first, &first_receipt).unwrap();
    let mut second = ExecutionJournal::new(Prior);
    let expected_second = second.begin_lifecycle_receipt().unwrap();
    let second_receipt = second
        .settle_transaction()
        .unwrap()
        .lifecycle_receipt
        .unwrap();
    assert_ne!(expected_first, expected_second);
    assert_eq!(first_receipt.events(), second_receipt.events());
    assert_eq!(
        validate_lifecycle_receipt_token(expected_second, &first_receipt),
        Err(JournalError::InvalidLifecycleReceipt)
    );
    validate_lifecycle_receipt_token(expected_second, &second_receipt).unwrap();
    assert!(
        first
            .settle_transaction()
            .unwrap()
            .lifecycle_receipt
            .is_none()
    );
    let next = first.begin_lifecycle_receipt().unwrap();
    assert_ne!(next, expected_first);
    let next_receipt = first
        .settle_transaction()
        .unwrap()
        .lifecycle_receipt
        .unwrap();
    assert_eq!(
        validate_lifecycle_receipt_token(expected_first, &next_receipt),
        Err(JournalError::InvalidLifecycleReceipt)
    );
}

#[test]
fn lifecycle_receipt_missing_begin_is_not_accepted_after_execution() {
    let mut journal = ExecutionJournal::new(Prior);
    invoke_native(&mut journal, &mut port(outcome()), &request(EXISTING, 100)).unwrap();
    assert_eq!(
        journal.begin_lifecycle_receipt(),
        Err(JournalError::InvalidLifecycleReceipt)
    );
    assert!(
        journal
            .settle_transaction()
            .unwrap()
            .lifecycle_receipt
            .is_none()
    );
}

#[test]
fn lifecycle_receipt_rejects_partial_native_on_expected_mismatch() {
    let mut journal = ExecutionJournal::new(Prior);
    journal.begin_lifecycle_receipt().unwrap();
    let mut result = outcome();
    result.raw_mutations.push(NativeRawMutation {
        address: EXISTING,
        key: KEY,
        expected: ConcreteRead::Absent,
        operation: put(&[7]),
    });
    assert!(matches!(
        invoke_native(&mut journal, &mut port(result), &request(EXISTING, 100)),
        Err(NativeAdapterError::RawExpectation {
            expected: ConcreteRead::Absent,
            observed: ConcreteRead::Present(_),
            ..
        })
    ));
    assert!(matches!(
        journal.settle_transaction(),
        Err(JournalError::InvalidLifecycleReceipt)
    ));
    assert!(
        journal
            .settle_transaction()
            .unwrap()
            .lifecycle_receipt
            .is_none()
    );
}

#[test]
fn lifecycle_receipt_records_creation_reset_and_preserves_existing_raw() {
    for (address, prior, should_reset) in [
        (CREATED, ConcreteRead::Absent, true),
        (EXISTING, ConcreteRead::Present(vec![0x80]), false),
    ] {
        let mut journal = ExecutionJournal::new(Prior);
        let expected = journal.begin_lifecycle_receipt().unwrap();
        let outer = journal.checkpoint();
        let mut result = outcome();
        result.raw_mutations.push(NativeRawMutation {
            address,
            key: KEY,
            expected: prior,
            operation: put(&[7]),
        });
        let completed =
            invoke_native(&mut journal, &mut port(result), &request(address, 100)).unwrap();
        assert_eq!(completed.status, CodeExecutionStatus::Success);
        assert_eq!(
            journal.raw_storage(address, KEY).unwrap(),
            ConcreteRead::Present(vec![7])
        );
        journal.revert_checkpoint(outer).unwrap();
        assert_eq!(
            journal.raw_storage(address, KEY).unwrap(),
            if should_reset {
                ConcreteRead::Absent
            } else {
                ConcreteRead::Present(vec![7])
            }
        );
        let settled = journal.settle_transaction().unwrap();
        let receipt = settled.lifecycle_receipt.as_ref().unwrap();
        validate_lifecycle_receipt_token(expected, receipt).unwrap();
        let starts = receipt
            .events()
            .iter()
            .filter(|event| matches!(event, JournalLifecycleEvent::NativeStarted { .. }))
            .count();
        let ends = receipt
            .events()
            .iter()
            .filter(|event| matches!(event, JournalLifecycleEvent::NativeObserved { .. }))
            .count();
        let resets: Vec<_> = receipt.events().iter().filter(|event| matches!(event, JournalLifecycleEvent::AccountReset { address: owner, .. } if *owner == address)).collect();
        assert_eq!(
            (starts, ends, resets.len()),
            (1, 1, usize::from(should_reset))
        );
        if should_reset {
            let events = receipt.events();
            let start = events
                .iter()
                .position(|event| matches!(event, JournalLifecycleEvent::NativeStarted { .. }))
                .unwrap();
            let creation = events.iter().position(|event| matches!(event, JournalLifecycleEvent::AccountCreated { address: owner, saved_absent: true, .. } if *owner == address)).unwrap();
            let observed = events
                .iter()
                .position(|event| matches!(event, JournalLifecycleEvent::NativeObserved { .. }))
                .unwrap();
            let reset = events.iter().position(|event| matches!(event, JournalLifecycleEvent::AccountReset { address: owner, .. } if *owner == address)).unwrap();
            assert!(start < creation && creation < observed && observed < reset);
        }
        assert!(matches!(
            receipt.events().last(),
            Some(JournalLifecycleEvent::TransactionEnd { observations: 1 })
        ));
        assert_eq!(
            settled.native_invocations[0].disposition,
            ConsensusNativeDisposition::OuterFrameReverted
        );
        if should_reset {
            assert!(settled.writes.raw_storage.is_empty());
        } else {
            assert_eq!(settled.writes.raw_storage[0].operation, put(&[7]));
        }
    }
}

#[test]
fn lifecycle_receipt_preserves_native_failure_and_outer_failure_effects() {
    for native_failure in [false, true] {
        let mut journal = ExecutionJournal::new(Prior);
        let expected = journal.begin_lifecycle_receipt().unwrap();
        let outer = journal.checkpoint();
        let mut result = outcome();
        let failure = NativeContractFailure {
            error: "native failure".into(),
        };
        if native_failure {
            result.status = NativeStatus::ContractFailure(failure.clone());
        }
        result.raw_mutations = vec![
            NativeRawMutation {
                address: EXISTING,
                key: KEY,
                expected: ConcreteRead::Present(vec![0x80]),
                operation: put(&[1]),
            },
            NativeRawMutation {
                address: EXISTING,
                key: KEY,
                expected: ConcreteRead::Present(vec![1]),
                operation: put(&[2]),
            },
        ];
        let completed =
            invoke_native(&mut journal, &mut port(result), &request(EXISTING, 100)).unwrap();
        assert_eq!(
            completed.status,
            if native_failure {
                CodeExecutionStatus::Failure(CodeExecutionError::Native(failure))
            } else {
                CodeExecutionStatus::Success
            }
        );
        assert_eq!(
            journal.raw_storage(EXISTING, KEY).unwrap(),
            ConcreteRead::Present(vec![2])
        );
        journal.revert_checkpoint(outer).unwrap();
        assert_eq!(
            journal.raw_storage(EXISTING, KEY).unwrap(),
            ConcreteRead::Present(vec![2])
        );
        let settled = journal.settle_transaction().unwrap();
        validate_lifecycle_receipt_token(expected, settled.lifecycle_receipt.as_ref().unwrap())
            .unwrap();
        assert_eq!(settled.writes.raw_storage[0].operation, put(&[2]));
        assert_eq!(settled.native_invocations[0].status, completed.status);
        assert_eq!(
            settled.native_invocations[0].disposition,
            if native_failure {
                ConsensusNativeDisposition::OwnFrameReverted
            } else {
                ConsensusNativeDisposition::OuterFrameReverted
            }
        );
        assert!(
            !settled
                .lifecycle_receipt
                .unwrap()
                .events()
                .iter()
                .any(|event| matches!(event, JournalLifecycleEvent::AccountReset { .. }))
        );
    }
}
