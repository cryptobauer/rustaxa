use super::*;
use crate::concrete_state_projection::FinalChainConcreteTransactionEffect;
use crate::native_projection_context::FinalChainNativeProjectionContext;

#[test]
fn reward_reads_reject_stale_wide_and_absence_aliases() {
    let address = [7; 20];
    let mut account = empty_account();
    account.nonce = FinalChainNonce::from_u64(3);
    account.balance.replace_after_mutation(U256::from(9));
    let accounts = HashMap::from([(address, account)]);
    let fact = FinalChainNativeAccount {
        exists: true,
        nonce: FinalChainNonce::from_u64(3),
        balance: 9.into(),
    };
    validate_native_context_reward_accounts(&accounts, &[(address, fact.clone())]).unwrap();
    for change in 0..5 {
        let mut stale = fact.clone();
        match change {
            0 => stale.balance = 8.into(),
            1 => stale.balance += num_bigint::BigInt::from(1_u8) << 256_usize,
            2 => stale.nonce = FinalChainNonce::from_u64(2),
            3 => stale.exists = false,
            _ => stale.balance = (-1).into(),
        }
        assert!(validate_native_context_reward_accounts(&accounts, &[(address, stale)]).is_err());
    }
    let absent = FinalChainNativeAccount {
        exists: false,
        nonce: Default::default(),
        balance: 0.into(),
    };
    validate_native_context_reward_accounts(&accounts, &[([8; 20], absent.clone())]).unwrap();
    assert!(validate_native_context_reward_accounts(&accounts, &[(address, absent)]).is_err());
    assert!(validate_native_context_reward_accounts(&accounts, &[([8; 20], fact)]).is_err());
}

#[test]
fn transient_raw_row_requires_initial_absence_put_and_final_delete() {
    let key = ConcreteStorageKey([9; 32]);
    let put = FinalChainNativeRawMutation {
        address: DPOS_CONTRACT_ADDRESS,
        key,
        expected: ConcreteRead::Absent,
        operation: FinalChainNativeRawOperation::Put(
            FinalChainNativeRawValue::new(vec![9]).unwrap(),
        ),
    };
    let delete = FinalChainNativeRawMutation {
        address: DPOS_CONTRACT_ADDRESS,
        key,
        expected: ConcreteRead::Present(vec![9]),
        operation: FinalChainNativeRawOperation::Delete,
    };
    let mut context = FinalChainNativeProjectionContext {
        request_id: [0; 32],
        projection_hash: [0; 32],
        lifecycle: vec![
            crate::native_projection_context::FinalChainLifecycleReceipt {
                logical_state: None,
                transaction_position: 0,
                transaction_hash: [0; 32],
                token: 1,
                event_count: 3,
                events: vec![
                    crate::native_projection_context::FinalChainLifecycleEvent::NativeStarted {
                        transaction: 0,
                        sequence: 0,
                    },
                    crate::native_projection_context::FinalChainLifecycleEvent::NativeObserved {
                        transaction: 0,
                        sequence: 0,
                    },
                    crate::native_projection_context::FinalChainLifecycleEvent::TransactionEnd {
                        observations: 1,
                    },
                ],
            },
        ],
        rewards: Default::default(),
        invocations: vec![FinalChainNativeInvocationContext {
            request: FinalChainNativeRequest {
                id: FinalChainNativeInvocationId {
                    transaction: 0_u32.into(),
                    sequence: 0,
                },
                period: 1_u64.into(),
                depth: 1,
                kind: FinalChainNativeCallKind::Call,
                is_static: false,
                caller: [1; 20],
                contract: DPOS_CONTRACT_ADDRESS,
                state_address: DPOS_CONTRACT_ADDRESS,
                value: FinalChainNativeValue::new(0_u8.into()),
                input: Vec::new(),
                supplied_gas: 100_000_u64.into(),
            },
            accounts: Vec::new(),
            raw_reads: vec![FinalChainNativeRawRead {
                address: DPOS_CONTRACT_ADDRESS,
                key,
                value: ConcreteRead::Absent,
            }],
            ordinary_mutations: Vec::new(),
            raw_mutations: vec![put.clone(), delete.clone()],
        }],
    };
    let effect = FinalChainConcreteTransactionEffect {
        storage: vec![FinalChainConcreteStorageProjection {
            contract: DPOS_CONTRACT_ADDRESS,
            key: key.0,
            value: Vec::new(),
        }],
        ..Default::default()
    };
    let validate = |context: &FinalChainNativeProjectionContext, effect: &_| {
        let fold = crate::native_projection_context::fold_lifecycle_raw(context)?;
        validate_native_context_transaction_storage(&fold.transactions[&0], effect)
    };
    assert_eq!(
        validate(&context, &effect).unwrap(),
        BTreeSet::from([(DPOS_CONTRACT_ADDRESS, key.0)])
    );
    // An isolated delete and deleting a preexisting row are not transient creation proofs.
    context.invocations[0].raw_reads[0].value = ConcreteRead::Present(vec![9]);
    context.invocations[0].raw_mutations = vec![delete.clone()];
    assert!(validate(&context, &effect).unwrap().is_empty());
    context.invocations[0].raw_mutations = vec![put, delete];
    context.invocations[0].raw_mutations[0].expected = ConcreteRead::Present(vec![8]);
    context.invocations[0].raw_reads[0].value = ConcreteRead::Present(vec![8]);
    assert!(validate(&context, &effect).unwrap().is_empty());
    let mut wrong = effect;
    wrong.storage[0].value = vec![9];
    assert!(validate(&context, &wrong).is_err());
}
#[test]
fn reset_baseline_rejects_old_catalog_rows() {
    use crate::native_projection_context::{
        FinalChainLifecycleEvent as E, FinalChainLifecycleReceipt,
    };
    let address = DPOS_CONTRACT_ADDRESS;
    let context = FinalChainNativeProjectionContext {
        request_id: [0; 32],
        projection_hash: [0; 32],
        invocations: Vec::new(),
        rewards: Default::default(),
        lifecycle: vec![FinalChainLifecycleReceipt {
            logical_state: None,
            transaction_position: 0,
            transaction_hash: [0; 32],
            token: 1,
            event_count: 4,
            events: vec![
                E::FrameOpened { parent: None },
                E::AccountCreated {
                    address,
                    frame: Some(0),
                    saved_absent: true,
                },
                E::AccountReset {
                    address,
                    creation: 1,
                    rollback_frame: 0,
                },
                E::TransactionEnd { observations: 0 },
            ],
        }],
    };
    assert!(validate_native_context_final_storage(&context, &[]).is_ok());
    let row = FinalChainConcreteStorageProjection {
        contract: address,
        key: [2; 32],
        value: vec![9],
    };
    assert!(validate_native_context_final_storage(&context, &[row]).is_err());
}
