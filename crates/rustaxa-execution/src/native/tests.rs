//! Tests native port conversions and journal read consistency.

use super::*;
use num_bigint::BigInt;
use rustaxa_consensus::native_session::{
    FinalChainNativeOrdinaryMutation, FinalChainNativeOutcome, FinalChainNativeRawMutation,
    FinalChainNativeRawOperation, FinalChainNativeStateReadError, FinalChainNativeStatus,
};
use rustaxa_evm::contracts::{
    ExecutionBalance, NativeJournalReadError, NativeOrdinaryAccountMutation, NativeRawMutation,
    NativeRawOperation,
};
use rustaxa_types::concrete_state::{ConcreteRead, ConcreteStorageKey};
use rustaxa_types::{FinalChainGas, FinalChainNonce};
use std::cell::RefCell;

struct ChangingJournal {
    account_reads: RefCell<Vec<rustaxa_evm::contracts::NativeJournalAccount>>,
    raw_reads: RefCell<Vec<ConcreteRead<Vec<u8>>>>,
}

impl NativeJournalRead for ChangingJournal {
    fn account(
        &self,
        _address: [u8; 20],
    ) -> Result<rustaxa_evm::contracts::NativeJournalAccount, NativeJournalReadError> {
        self.account_reads
            .borrow_mut()
            .pop()
            .ok_or_else(|| NativeJournalReadError::Invariant("missing account read".into()))
    }

    fn raw_storage(
        &self,
        _address: [u8; 20],
        _key: &ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, NativeJournalReadError> {
        self.raw_reads
            .borrow_mut()
            .pop()
            .ok_or_else(|| NativeJournalReadError::Invariant("missing raw read".into()))
    }
}

fn journal_account(balance: i64) -> rustaxa_evm::contracts::NativeJournalAccount {
    rustaxa_evm::contracts::NativeJournalAccount {
        exists: true,
        nonce: FinalChainNonce::from_u64(3),
        balance: ExecutionBalance::new(BigInt::from(balance)),
    }
}

#[test]
fn recorder_rejects_changed_account_and_raw_repeats() {
    let journal = ChangingJournal {
        account_reads: RefCell::new(vec![journal_account(8), journal_account(7)]),
        raw_reads: RefCell::new(vec![
            ConcreteRead::Tombstone,
            ConcreteRead::Present(Vec::new()),
        ]),
    };
    let read = RecordingRead::new(&journal, RecordedReads::default());
    assert_eq!(read.account([1; 20]).unwrap().balance, BigInt::from(7));
    assert!(matches!(
        read.account([1; 20]),
        Err(FinalChainNativeStateReadError::Invariant(error))
            if error.contains("account read changed")
    ));
    let key = ConcreteStorageKey([2; 32]);
    assert_eq!(
        read.raw_storage([3; 20], &key).unwrap(),
        ConcreteRead::Present(Vec::new())
    );
    assert!(matches!(
        read.raw_storage([3; 20], &key),
        Err(FinalChainNativeStateReadError::Invariant(error))
            if error.contains("raw read changed")
    ));
}

#[test]
fn prior_read_validation_rejects_change_before_native_invoke() {
    let journal = ChangingJournal {
        account_reads: RefCell::new(vec![journal_account(8), journal_account(7)]),
        raw_reads: RefCell::new(vec![]),
    };
    let prepare = RecordingRead::new(&journal, RecordedReads::default());
    prepare.account([1; 20]).unwrap();
    let invoke = RecordingRead::new(&journal, prepare.into_reads());
    assert!(matches!(
        invoke.validate_previous(),
        Err(FinalChainNativeStateReadError::Invariant(_))
    ));
}

#[test]
fn prior_raw_validation_compares_the_classified_value() {
    let journal = ChangingJournal {
        account_reads: RefCell::new(vec![]),
        raw_reads: RefCell::new(vec![
            ConcreteRead::Present(Vec::new()),
            ConcreteRead::Tombstone,
            ConcreteRead::Tombstone,
        ]),
    };
    let address = [3; 20];
    let key = ConcreteStorageKey([2; 32]);
    let prepare = RecordingRead::new(&journal, RecordedReads::default());
    prepare.raw_storage(address, &key).unwrap();
    let invoke = RecordingRead::new(&journal, prepare.into_reads());
    invoke.validate_previous().unwrap();
    assert!(matches!(
        invoke.validate_previous(),
        Err(FinalChainNativeStateReadError::Invariant(error)) if error.contains("raw read changed")
    ));
    assert_eq!(
        invoke.into_reads().raw[&(address, key)],
        ConcreteRead::Tombstone
    );
}

#[test]
fn malformed_proof_mapping_does_not_classify_diagnostic_text() {
    let text = "malformed nested slashing proof RLP".to_owned();
    assert_eq!(
        native_port_error(FinalChainNativeSessionError::MalformedNestedSlashingProof(
            text.clone()
        )),
        NativePortError::MalformedNestedSlashingProof(text.clone()),
    );
    assert!(matches!(
        native_port_error(FinalChainNativeSessionError::Domain(text.clone())),
        NativePortError::Domain(_)
    ));
    assert!(matches!(
        native_port_error(FinalChainNativeSessionError::RawIntegrity(text)),
        NativePortError::Domain(_)
    ));
    assert!(matches!(
        native_port_error(FinalChainNativeSessionError::StateRead(
            FinalChainNativeStateReadError::Invariant("read failed".into())
        )),
        NativePortError::Journal(_)
    ));
}

#[test]
fn input_conversion_keeps_alias_scope_and_mutation_bytes() {
    use rustaxa_consensus::native_session::{
        FinalChainNativeInputAlias, FinalChainNativeInputAliasScope, FinalChainNativeInputMutation,
    };
    for (scope, expected_scope) in [
        (
            FinalChainNativeInputAliasScope::OwnedInputOnly,
            rustaxa_evm::contracts::NativeInputAliasScope::OwnedInputOnly,
        ),
        (
            FinalChainNativeInputAliasScope::SharedJournal,
            rustaxa_evm::contracts::NativeInputAliasScope::SharedJournal,
        ),
    ] {
        let converted = native_alias(FinalChainNativeInputAlias {
            scope,
            address: [3; 20],
            key: ConcreteStorageKey([4; 32]),
            offset: 17,
            length: 31,
        });
        assert_eq!(converted.scope, expected_scope);
        assert_eq!(converted.address, [3; 20]);
        assert_eq!(converted.key, ConcreteStorageKey([4; 32]));
        assert_eq!((converted.offset, converted.length), (17, 31));
    }
    let converted = native_input_mutation(FinalChainNativeInputMutation {
        offset: 41,
        expected: 0xff,
        replacement: 0,
    });
    assert_eq!(
        (converted.offset, converted.expected, converted.replacement),
        (41, 0xff, 0)
    );
}

#[test]
fn raw_conversion_keeps_repeated_key_order_and_exact_bytes() {
    let key = ConcreteStorageKey([7; 32]);
    let rows = vec![
        FinalChainNativeRawMutation {
            address: [5; 20],
            key,
            expected: ConcreteRead::Present(vec![1]),
            operation: FinalChainNativeRawOperation::Delete,
        },
        FinalChainNativeRawMutation {
            address: [5; 20],
            key,
            expected: ConcreteRead::Tombstone,
            operation: FinalChainNativeRawOperation::Put(
                rustaxa_consensus::native_session::FinalChainNativeRawValue::new(vec![0, 9])
                    .unwrap(),
            ),
        },
    ];
    let converted = raw_mutations(&rows).unwrap();
    assert_eq!(converted.len(), 2);
    assert_eq!(converted[0].key, converted[1].key);
    assert!(matches!(converted[0].operation, NativeRawOperation::Delete));
    assert!(
        matches!(&converted[1].operation, NativeRawOperation::Put(value) if value.as_bytes() == [0, 9])
    );
}

#[test]
fn conversion_preserves_signed_balances_and_raw_classification() {
    let wide = -(BigInt::from(1_u8) << 300_usize) + BigInt::from(5_u8);
    let outcome = FinalChainNativeOutcome {
        status: FinalChainNativeStatus::Success,
        gas_used: FinalChainGas::new(9),
        output: vec![1],
        account_mutations: vec![
            FinalChainNativeOrdinaryMutation::EnsureExists {
                address: [3; 20],
                expected_exists: false,
            },
            FinalChainNativeOrdinaryMutation::Touch {
                address: [4; 20],
                expected_exists: true,
            },
            FinalChainNativeOrdinaryMutation::BalanceReplace {
                address: [4; 20],
                expected_exists: true,
                expected: wide.clone(),
                replacement: &wide + BigInt::from(11_u8),
            },
        ],
        raw_mutations: vec![
            FinalChainNativeRawMutation {
                address: [5; 20],
                key: ConcreteStorageKey([6; 32]),
                expected: ConcreteRead::Tombstone,
                operation: FinalChainNativeRawOperation::Delete,
            },
            FinalChainNativeRawMutation {
                address: [5; 20],
                key: ConcreteStorageKey([7; 32]),
                expected: ConcreteRead::Present(Vec::new()),
                operation: FinalChainNativeRawOperation::Put(
                    rustaxa_consensus::native_session::FinalChainNativeRawValue::new(vec![0, 9])
                        .unwrap(),
                ),
            },
        ],
        logs: Vec::new(),
    };
    let converted = native_outcome(outcome).unwrap();
    assert_eq!(converted.gas_used, FinalChainGas::new(9));
    assert!(matches!(
        &converted.account_mutations[2],
        NativeOrdinaryAccountMutation::Balance {
            expected,
            replacement,
            ..
        } if expected.value() == &wide
            && replacement.value() == &(&wide + BigInt::from(11_u8))
    ));
    assert!(matches!(
        &converted.raw_mutations[0],
        NativeRawMutation {
            expected: ConcreteRead::Tombstone,
            operation: NativeRawOperation::Delete,
            ..
        }
    ));
    assert!(matches!(
        &converted.account_mutations[..2],
        [
            NativeOrdinaryAccountMutation::EnsureExists {
                expected_exists: false,
                ..
            },
            NativeOrdinaryAccountMutation::Touch {
                expected_exists: true,
                ..
            }
        ]
    ));
    assert!(matches!(
        &converted.raw_mutations[1],
        NativeRawMutation {
            expected: ConcreteRead::Present(empty),
            operation: NativeRawOperation::Put(value),
            ..
        } if empty.is_empty() && value.as_bytes() == [0, 9]
    ));
}
