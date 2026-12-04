use super::*;

#[test]
fn raw_lineage_preserves_journal_and_prepared_view_classifications() {
    use rustaxa_types::concrete_state::{ConcreteRead, ConcreteStorageKey};
    let (mut context, _) = fixture();
    let address = crate::final_chain::DPOS_CONTRACT_ADDRESS;
    let key = ConcreteStorageKey([8; 32]);
    context.invocations[0].raw_reads = vec![FinalChainNativeRawRead {
        address,
        key,
        value: ConcreteRead::Present(vec![1]),
    }];
    context.invocations[0].raw_mutations = vec![FinalChainNativeRawMutation {
        address,
        key,
        expected: ConcreteRead::Present(vec![1]),
        operation: FinalChainNativeRawOperation::Delete,
    }];
    let mut second = context.invocations[0].clone();
    second.request.id.sequence = 1;
    second.raw_reads[0].value = ConcreteRead::Present(Vec::new());
    second.raw_mutations.clear();
    context.invocations.push(second);
    test_simple_lifecycle(&mut context);
    validate_raw_lineage(&context).unwrap();
    context.invocations[1].raw_reads[0].value = ConcreteRead::Tombstone;
    assert!(
        validate_raw_lineage(&context)
            .unwrap_err()
            .to_string()
            .contains("READ_LINEAGE_MISMATCH")
    );
    context.invocations[1].request.id.transaction = 1_u32.into();
    test_simple_lifecycle(&mut context);
    validate_raw_lineage(&context).unwrap();
    context.invocations[1].raw_reads[0].value = ConcreteRead::Absent;
    validate_raw_lineage(&context).unwrap();
    context.invocations[1].raw_reads[0].value = ConcreteRead::Present(vec![2]);
    assert!(
        validate_raw_lineage(&context)
            .unwrap_err()
            .to_string()
            .contains("READ_LINEAGE_MISMATCH")
    );
    // A prior invocation's write cannot supply the next invocation's missing read.
    context.invocations[1].request.id.transaction = 0_u32.into();
    context.invocations[1].raw_reads.clear();
    let mut mutation = context.invocations[0].raw_mutations[0].clone();
    mutation.expected = ConcreteRead::Present(Vec::new());
    context.invocations[1].raw_mutations.push(mutation);
    test_simple_lifecycle(&mut context);
    assert!(
        validate_raw_lineage(&context)
            .unwrap_err()
            .to_string()
            .contains("RAW_EXPECTED_MISMATCH")
    );
    context.invocations.truncate(1);
    test_simple_lifecycle(&mut context);
    context.invocations[0].raw_mutations[0].expected = ConcreteRead::Tombstone;
    assert!(
        validate_raw_lineage(&context)
            .unwrap_err()
            .to_string()
            .contains("RAW_EXPECTED_MISMATCH")
    );
}

#[test]
fn lifecycle_reset_removes_only_the_created_account_raw_effects() {
    use rustaxa_types::concrete_state::{ConcreteRead, ConcreteStorageKey};
    let (mut context, _) = fixture();
    let address = crate::final_chain::DPOS_CONTRACT_ADDRESS;
    let other = crate::final_chain::SLASHING_CONTRACT_ADDRESS;
    let key = ConcreteStorageKey([7; 32]);
    context.invocations[0].raw_reads = vec![
        FinalChainNativeRawRead {
            address,
            key,
            value: ConcreteRead::Absent,
        },
        FinalChainNativeRawRead {
            address: other,
            key,
            value: ConcreteRead::Absent,
        },
    ];
    context.invocations[0].raw_mutations = [address, other]
        .into_iter()
        .map(|address| FinalChainNativeRawMutation {
            address,
            key,
            expected: ConcreteRead::Absent,
            operation: FinalChainNativeRawOperation::Put(
                crate::native_session::FinalChainNativeRawValue::new(vec![1]).unwrap(),
            ),
        })
        .collect();
    use FinalChainLifecycleEvent::*;
    let events = vec![
        FrameOpened { parent: None },
        NativeStarted {
            transaction: 0,
            sequence: 0,
        },
        AccountCreated {
            address,
            frame: Some(0),
            saved_absent: true,
        },
        NativeObserved {
            transaction: 0,
            sequence: 0,
        },
        AccountReset {
            address,
            creation: 2,
            rollback_frame: 0,
        },
        TransactionEnd { observations: 1 },
    ];
    context.lifecycle = vec![test_receipt(0, events)];
    let fold = fold_lifecycle_raw(&context).unwrap();
    assert!(!fold.final_values.contains_key(&(address, key)));
    assert_eq!(fold.final_values.get(&(other, key)), Some(&vec![1]));
    assert!(fold.absent_accounts.contains(&address));
    assert!(!fold.transactions[&0].values.contains_key(&(address, key)));
    let witness = &fold.transactions[&0].erased[&(address, key)][0];
    assert_eq!(
        (witness.sequence, witness.observed, witness.reset),
        (0, 3, 4)
    );
    assert_eq!(witness.value, vec![1]);
    assert!(!fold.transactions[&0].erased.contains_key(&(other, key)));
    let mut second = context.invocations[0].clone();
    second.request.id.sequence = 1;
    second.raw_reads.retain(|read| read.address == address);
    second
        .raw_mutations
        .retain(|mutation| mutation.address == address);
    context.invocations.push(second);
    context.lifecycle[0].events.pop();
    context.lifecycle[0].events.extend([
        NativeStarted {
            transaction: 0,
            sequence: 1,
        },
        NativeObserved {
            transaction: 0,
            sequence: 1,
        },
        TransactionEnd { observations: 2 },
    ]);
    context.lifecycle[0].event_count = context.lifecycle[0].events.len();
    let fold = fold_lifecycle_raw(&context).unwrap();
    assert!(!fold.transactions[&0].erased.contains_key(&(address, key)));
    assert_eq!(
        fold.transactions[&0].values.get(&(address, key)),
        Some(&vec![1])
    );
    context.invocations.pop();
    context.lifecycle[0].events.truncate(5);
    context.lifecycle[0]
        .events
        .push(TransactionEnd { observations: 1 });
    context.lifecycle[0].event_count = context.lifecycle[0].events.len();
    context.lifecycle[0].events.remove(4);
    context.lifecycle[0].event_count -= 1;
    assert_eq!(
        fold_lifecycle_raw(&context)
            .unwrap()
            .final_values
            .get(&(address, key)),
        Some(&vec![1])
    );
}

#[test]
fn lifecycle_intervals_and_expected_values_are_checked() {
    use FinalChainLifecycleEvent::*;
    use rustaxa_types::concrete_state::{ConcreteRead, ConcreteStorageKey};
    let (mut context, _) = fixture();
    let address = crate::final_chain::DPOS_CONTRACT_ADDRESS;
    let key = ConcreteStorageKey([8; 32]);
    context.invocations[0].raw_reads = vec![FinalChainNativeRawRead {
        address,
        key,
        value: ConcreteRead::Absent,
    }];
    context.invocations[0].raw_mutations = vec![
        FinalChainNativeRawMutation {
            address,
            key,
            expected: ConcreteRead::Absent,
            operation: FinalChainNativeRawOperation::Put(
                crate::native_session::FinalChainNativeRawValue::new(vec![1]).unwrap(),
            ),
        },
        FinalChainNativeRawMutation {
            address,
            key,
            expected: ConcreteRead::Present(vec![1]),
            operation: FinalChainNativeRawOperation::Delete,
        },
    ];
    assert!(fold_lifecycle_raw(&context).is_ok());
    context.invocations[0].raw_mutations[1].expected = ConcreteRead::Absent;
    assert!(fold_lifecycle_raw(&context).is_err());
    context.invocations[0].raw_mutations[1].expected = ConcreteRead::Present(vec![1]);
    for bad in [
        vec![
            NativeStarted {
                transaction: 0,
                sequence: 0,
            },
            NativeStarted {
                transaction: 0,
                sequence: 0,
            },
            TransactionEnd { observations: 0 },
        ],
        vec![
            NativeStarted {
                transaction: 0,
                sequence: 0,
            },
            NativeObserved {
                transaction: 0,
                sequence: 1,
            },
            TransactionEnd { observations: 1 },
        ],
        vec![
            NativeStarted {
                transaction: 0,
                sequence: 0,
            },
            TransactionEnd { observations: 0 },
        ],
        vec![
            FrameOpened { parent: None },
            AccountCreated {
                address,
                frame: Some(0),
                saved_absent: true,
            },
            NativeStarted {
                transaction: 0,
                sequence: 0,
            },
            AccountReset {
                address,
                creation: 1,
                rollback_frame: 0,
            },
            NativeObserved {
                transaction: 0,
                sequence: 0,
            },
            TransactionEnd { observations: 1 },
        ],
    ] {
        context.lifecycle = vec![test_receipt(0, bad)];
        assert!(fold_lifecycle_raw(&context).is_err());
    }
}

#[test]
fn reset_then_recreate_and_multiple_calls_keep_only_later_effects() {
    use FinalChainLifecycleEvent::*;
    use rustaxa_types::concrete_state::{ConcreteRead, ConcreteStorageKey};
    let (mut context, _) = fixture();
    let address = crate::final_chain::DPOS_CONTRACT_ADDRESS;
    let key = ConcreteStorageKey([4; 32]);
    context.invocations[0].raw_reads = vec![FinalChainNativeRawRead {
        address,
        key,
        value: ConcreteRead::Absent,
    }];
    context.invocations[0].raw_mutations = vec![FinalChainNativeRawMutation {
        address,
        key,
        expected: ConcreteRead::Absent,
        operation: FinalChainNativeRawOperation::Put(
            crate::native_session::FinalChainNativeRawValue::new(vec![1]).unwrap(),
        ),
    }];
    let mut second = context.invocations[0].clone();
    second.request.id.sequence = 1;
    second.raw_mutations[0].operation = FinalChainNativeRawOperation::Put(
        crate::native_session::FinalChainNativeRawValue::new(vec![2]).unwrap(),
    );
    context.invocations.push(second);
    context.lifecycle = vec![test_receipt(
        0,
        vec![
            FrameOpened { parent: None },
            NativeStarted {
                transaction: 0,
                sequence: 0,
            },
            AccountCreated {
                address,
                frame: Some(0),
                saved_absent: true,
            },
            NativeObserved {
                transaction: 0,
                sequence: 0,
            },
            AccountReset {
                address,
                creation: 2,
                rollback_frame: 0,
            },
            NativeStarted {
                transaction: 0,
                sequence: 1,
            },
            AccountCreated {
                address,
                frame: Some(0),
                saved_absent: true,
            },
            NativeObserved {
                transaction: 0,
                sequence: 1,
            },
            TransactionEnd { observations: 2 },
        ],
    )];
    let fold = fold_lifecycle_raw(&context).unwrap();
    assert_eq!(fold.final_values.get(&(address, key)), Some(&vec![2]));
    assert_eq!(
        fold.transactions[&0].values.get(&(address, key)),
        Some(&vec![2])
    );
    context.invocations[1].raw_reads[0].value = ConcreteRead::Present(vec![1]);
    assert!(fold_lifecycle_raw(&context).is_err());
}

#[test]
fn a_creation_without_reset_does_not_clear_a_previous_native_write() {
    use FinalChainLifecycleEvent::*;
    use rustaxa_types::concrete_state::{ConcreteRead, ConcreteStorageKey};
    let (mut context, _) = fixture();
    let address = crate::final_chain::DPOS_CONTRACT_ADDRESS;
    let key = ConcreteStorageKey([6; 32]);
    context.invocations[0].raw_reads = vec![FinalChainNativeRawRead {
        address,
        key,
        value: ConcreteRead::Absent,
    }];
    context.invocations[0].raw_mutations = vec![FinalChainNativeRawMutation {
        address,
        key,
        expected: ConcreteRead::Absent,
        operation: FinalChainNativeRawOperation::Put(
            crate::native_session::FinalChainNativeRawValue::new(vec![1]).unwrap(),
        ),
    }];
    let mut second = context.invocations[0].clone();
    second.request.id.sequence = 1;
    second.raw_reads[0].value = ConcreteRead::Present(vec![1]);
    second.raw_mutations.clear();
    context.invocations.push(second);
    context.lifecycle = vec![test_receipt(
        0,
        vec![
            FrameOpened { parent: None },
            NativeStarted {
                transaction: 0,
                sequence: 0,
            },
            NativeObserved {
                transaction: 0,
                sequence: 0,
            },
            NativeStarted {
                transaction: 0,
                sequence: 1,
            },
            AccountCreated {
                address,
                frame: Some(0),
                saved_absent: true,
            },
            NativeObserved {
                transaction: 0,
                sequence: 1,
            },
            TransactionEnd { observations: 2 },
        ],
    )];
    assert_eq!(
        fold_lifecycle_raw(&context)
            .unwrap()
            .final_values
            .get(&(address, key)),
        Some(&vec![1])
    );
}

#[test]
fn retained_input_change_requires_the_live_write_and_prior_bytes() {
    use rustaxa_types::concrete_state::{ConcreteRead, ConcreteStorageKey};
    let (mut context, _) = fixture();
    let address = crate::final_chain::DPOS_CONTRACT_ADDRESS;
    let key = ConcreteStorageKey([1; 32]);
    let call = &mut context.invocations[0];
    call.raw_reads = vec![FinalChainNativeRawRead {
        address,
        key,
        value: ConcreteRead::Absent,
    }];
    call.raw_mutations = vec![FinalChainNativeRawMutation {
        address,
        key,
        expected: ConcreteRead::Absent,
        operation: FinalChainNativeRawOperation::Put(
            crate::native_session::FinalChainNativeRawValue::new(vec![3; 32]).unwrap(),
        ),
    }];
    let change = |sequence, key, previous| FinalChainLifecycleEvent::NativeInputChanged {
        sequence,
        address,
        key,
        previous,
        value: [0; 32],
    };
    context.lifecycle[0]
        .events
        .insert(2, change(0, key, [3; 32]));
    context.lifecycle[0].event_count += 1;
    assert_eq!(
        fold_lifecycle_raw(&context).unwrap().final_values[&(address, key)],
        vec![0; 32]
    );
    for invalid in [
        change(1, key, [3; 32]),
        change(0, ConcreteStorageKey([2; 32]), [3; 32]),
        change(0, key, [4; 32]),
    ] {
        context.lifecycle[0].events[2] = invalid;
        assert!(fold_lifecycle_raw(&context).is_err());
    }
}
