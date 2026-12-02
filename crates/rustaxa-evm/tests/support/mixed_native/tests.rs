use super::*;
use num_bigint::BigInt;
use rustaxa_types::{FinalChainGas, FinalChainNonce};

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
    let converted = native_outcome(&outcome).unwrap();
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
