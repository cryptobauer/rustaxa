use super::super::FinalChainNativeStateReadError;
use super::*;
use rustaxa_types::FinalChainBlockNumber;
use rustaxa_types::concrete_state::{
    ConcreteRead, ConcreteReadError, ConcreteStateIdentity, ConcreteStorageKey,
};
use std::cell::RefCell;

const CONTRACT: [u8; 20] = DPOS_CONTRACT_ADDRESS;
const RECIPIENT: [u8; 20] = [0x44; 20];

struct DeniedAccountReads {
    error: FinalChainNativeStateReadError,
    attempts: RefCell<Vec<[u8; 20]>>,
    raw_attempts: RefCell<Vec<([u8; 20], ConcreteStorageKey)>>,
}

impl FinalChainNativeStateRead for DeniedAccountReads {
    fn account(
        &self,
        address: [u8; 20],
    ) -> Result<FinalChainNativeAccount, FinalChainNativeStateReadError> {
        self.attempts.borrow_mut().push(address);
        Err(self.error.clone())
    }

    fn raw_storage(
        &self,
        address: [u8; 20],
        key: &ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, FinalChainNativeStateReadError> {
        self.raw_attempts.borrow_mut().push((address, *key));
        Err(self.error.clone())
    }
}

#[test]
fn bounded_transition_account_reads_and_balances_reject_unavailable_state_without_staging() {
    // This synthetic identity carries no historical-state authority.
    let identity = ConcreteStateIdentity {
        period: FinalChainBlockNumber::new(7),
        state_root: [0x71; 32],
    };
    for error in [
        FinalChainNativeStateReadError::State(ConcreteReadError::HistoryUnavailable(identity)),
        FinalChainNativeStateReadError::Invariant(
            "bounded account reads are unavailable".to_owned(),
        ),
    ] {
        let reader = DeniedAccountReads {
            error: error.clone(),
            attempts: RefCell::new(Vec::new()),
            raw_attempts: RefCell::new(Vec::new()),
        };
        let mut accounts = StagedDposAccountPort::from_state(&reader);
        let initial_accounts = accounts.accounts.clone();
        let initial_mutations = accounts.mutations.clone();
        let expected_attempts = [
            CONTRACT, CONTRACT, CONTRACT, RECIPIENT, RECIPIENT, CONTRACT, CONTRACT, RECIPIENT,
            RECIPIENT,
        ]
        .repeat(2);

        // A retry must read again rather than fabricate an empty account.
        for _ in 0..2 {
            let actual = accounts.account(CONTRACT).unwrap_err();
            assert_eq!(
                actual.downcast_ref::<FinalChainNativeStateReadError>(),
                Some(&error)
            );
            assert_eq!(accounts.accounts, initial_accounts);
            assert_eq!(accounts.mutations, initial_mutations);
            for amount in [BigUint::default(), BigUint::from(9_u8)] {
                for address in [CONTRACT, RECIPIENT] {
                    let actual = accounts.add_balance(address, &amount).unwrap_err();
                    assert_eq!(
                        actual.downcast_ref::<FinalChainNativeStateReadError>(),
                        Some(&error)
                    );
                    assert_eq!(accounts.accounts, initial_accounts);
                    assert_eq!(accounts.mutations, initial_mutations);

                    let actual = accounts.subtract_balance(address, &amount).unwrap_err();
                    assert_eq!(
                        actual.downcast_ref::<FinalChainNativeStateReadError>(),
                        Some(&error)
                    );
                    assert_eq!(accounts.accounts, initial_accounts);
                    assert_eq!(accounts.mutations, initial_mutations);
                }
            }
        }
        assert_eq!(*reader.attempts.borrow(), expected_attempts);
        assert!(reader.raw_attempts.borrow().is_empty());
        assert_eq!(accounts.into_mutations(), initial_mutations);
    }
}

#[test]
fn bounded_transition_account_absence_and_existing_zero_keep_distinct_effect_expectations() {
    struct AccountFact(FinalChainNativeAccount);

    impl FinalChainNativeStateRead for AccountFact {
        fn account(
            &self,
            _address: [u8; 20],
        ) -> Result<FinalChainNativeAccount, FinalChainNativeStateReadError> {
            Ok(self.0.clone())
        }

        fn raw_storage(
            &self,
            _address: [u8; 20],
            _key: &ConcreteStorageKey,
        ) -> Result<ConcreteRead<Vec<u8>>, FinalChainNativeStateReadError> {
            panic!("account operations must not read raw storage");
        }
    }

    for exists in [false, true] {
        let supplied = fact(exists, 0, BigInt::default());
        let reader = AccountFact(supplied.clone());
        let mut accounts = StagedDposAccountPort::from_state(&reader);
        assert_eq!(accounts.account(CONTRACT).unwrap(), supplied);
        assert!(accounts.mutations.is_empty());
        accounts
            .subtract_balance(CONTRACT, &BigUint::default())
            .unwrap();
        accounts.add_balance(CONTRACT, &BigUint::default()).unwrap();
        assert_eq!(
            accounts.account(CONTRACT).unwrap(),
            fact(true, 0, BigInt::default())
        );
        assert_eq!(
            accounts.into_mutations(),
            vec![
                FinalChainNativeOrdinaryMutation::EnsureExists {
                    address: CONTRACT,
                    expected_exists: exists,
                },
                FinalChainNativeOrdinaryMutation::Touch {
                    address: CONTRACT,
                    expected_exists: true,
                },
            ]
        );
    }
}

fn fact(exists: bool, nonce: u64, balance: BigInt) -> FinalChainNativeAccount {
    FinalChainNativeAccount {
        exists,
        nonce: FinalChainNonce::from_u64(nonce),
        balance,
    }
}

fn legacy_account(balance: u64) -> Account {
    let mut account = empty_account();
    account.balance.replace_after_mutation(U256::from(balance));
    account
}

#[test]
fn staged_transfer_preserves_full_signed_balances_and_order() {
    let wide = (BigInt::from(1_u8) << 320_usize) + BigInt::from(9_u8);
    let amount = BigUint::from(7_u8);
    let mut accounts = StagedDposAccountPort::new([
        (CONTRACT, fact(true, 3, wide.clone())),
        (RECIPIENT, fact(true, 4, BigInt::from(-11))),
    ])
    .unwrap();

    transfer_dpos_contract_balance(&mut accounts, RECIPIENT, &amount, "insufficient").unwrap();

    assert_eq!(
        accounts.into_mutations(),
        vec![
            FinalChainNativeOrdinaryMutation::BalanceReplace {
                address: CONTRACT,
                expected_exists: true,
                expected: wide.clone(),
                replacement: &wide - BigInt::from(7_u8),
            },
            FinalChainNativeOrdinaryMutation::BalanceReplace {
                address: RECIPIENT,
                expected_exists: true,
                expected: BigInt::from(-11),
                replacement: BigInt::from(-4),
            },
        ]
    );
}

#[test]
fn staged_transfer_checks_complete_negative_source_before_effects() {
    let mut accounts = StagedDposAccountPort::new([
        (CONTRACT, fact(true, 0, BigInt::from(-1))),
        (RECIPIENT, fact(false, 0, BigInt::default())),
    ])
    .unwrap();

    assert_eq!(
        transfer_dpos_contract_balance(
            &mut accounts,
            RECIPIENT,
            &BigUint::default(),
            "insufficient exact balance",
        )
        .unwrap_err()
        .to_string(),
        "insufficient exact balance"
    );
    assert!(accounts.into_mutations().is_empty());
}

#[test]
fn staged_context_rejects_noncanonical_absence_but_accepts_existing_negative_balance() {
    assert!(
        StagedDposAccountPort::new([(CONTRACT, fact(false, 1, BigInt::default()),)])
            .unwrap_err()
            .to_string()
            .contains("absent staged native account has nonzero state")
    );
    assert!(
        StagedDposAccountPort::new([(CONTRACT, fact(false, 0, BigInt::from(-1)),)])
            .unwrap_err()
            .to_string()
            .contains("absent staged native account has nonzero state")
    );
    assert!(StagedDposAccountPort::new([(CONTRACT, fact(true, 0, BigInt::from(-1)),)]).is_ok());
    assert!(
        StagedDposAccountPort::new([
            (CONTRACT, fact(true, 0, BigInt::default())),
            (CONTRACT, fact(true, 0, BigInt::default())),
        ])
        .unwrap_err()
        .to_string()
        .contains("duplicate staged native account context")
    );
}

#[test]
fn zero_transfer_retains_distinct_ensure_and_touch_operations() {
    let mut accounts = StagedDposAccountPort::new([
        (CONTRACT, fact(false, 0, BigInt::default())),
        (RECIPIENT, fact(true, 0, BigInt::default())),
    ])
    .unwrap();

    transfer_dpos_contract_balance(
        &mut accounts,
        RECIPIENT,
        &BigUint::default(),
        "insufficient",
    )
    .unwrap();

    assert_eq!(
        accounts.into_mutations(),
        vec![
            FinalChainNativeOrdinaryMutation::EnsureExists {
                address: CONTRACT,
                expected_exists: false,
            },
            FinalChainNativeOrdinaryMutation::Touch {
                address: RECIPIENT,
                expected_exists: true,
            },
        ]
    );
}

#[test]
fn self_transfer_retains_two_sequential_balance_replacements() {
    let mut accounts =
        StagedDposAccountPort::new([(CONTRACT, fact(true, 0, BigInt::from(10_u8)))]).unwrap();

    transfer_dpos_contract_balance(
        &mut accounts,
        CONTRACT,
        &BigUint::from(4_u8),
        "insufficient",
    )
    .unwrap();

    assert_eq!(
        accounts.into_mutations(),
        vec![
            FinalChainNativeOrdinaryMutation::BalanceReplace {
                address: CONTRACT,
                expected_exists: true,
                expected: BigInt::from(10_u8),
                replacement: BigInt::from(6_u8),
            },
            FinalChainNativeOrdinaryMutation::BalanceReplace {
                address: CONTRACT,
                expected_exists: true,
                expected: BigInt::from(6_u8),
                replacement: BigInt::from(10_u8),
            },
        ]
    );
}

#[test]
fn legacy_map_and_staged_port_agree_for_bounded_transfer() {
    let mut legacy = HashMap::from([
        (CONTRACT, legacy_account(10)),
        (RECIPIENT, legacy_account(2)),
    ]);
    let mut staged = StagedDposAccountPort::new([
        (CONTRACT, fact(true, 0, BigInt::from(10_u8))),
        (RECIPIENT, fact(true, 0, BigInt::from(2_u8))),
    ])
    .unwrap();

    transfer_dpos_contract_balance(&mut legacy, RECIPIENT, &BigUint::from(3_u8), "insufficient")
        .unwrap();
    transfer_dpos_contract_balance(&mut staged, RECIPIENT, &BigUint::from(3_u8), "insufficient")
        .unwrap();

    assert_eq!(*legacy[&CONTRACT].balance.as_u256(), U256::from(7_u8));
    assert_eq!(*legacy[&RECIPIENT].balance.as_u256(), U256::from(5_u8));
    assert_eq!(
        staged.account(CONTRACT).unwrap().balance,
        BigInt::from(7_u8)
    );
    assert_eq!(
        staged.account(RECIPIENT).unwrap().balance,
        BigInt::from(5_u8)
    );
}

#[test]
fn legacy_zero_transfer_retains_bounded_kernel_encoding_transition() {
    let mut contract = empty_account();
    contract.balance =
        rustaxa_types::FinalChainAccountBalance::from_cpp_genesis_bytes(&[0_u8; 32]).unwrap();
    let mut recipient = empty_account();
    recipient.balance =
        rustaxa_types::FinalChainAccountBalance::from_cpp_genesis_bytes(&[0_u8; 32]).unwrap();
    let mut accounts = HashMap::from([(CONTRACT, contract), (RECIPIENT, recipient)]);

    transfer_dpos_contract_balance(
        &mut accounts,
        RECIPIENT,
        &BigUint::default(),
        "insufficient",
    )
    .unwrap();

    assert!(accounts[&CONTRACT].balance.to_snapshot_bytes().is_empty());
    assert!(accounts[&RECIPIENT].balance.to_snapshot_bytes().is_empty());
}
