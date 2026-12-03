//! Host account code, transient storage and log behavior.

use super::*;

#[test]
fn code_access_validates_loaded_and_staged_bytes() {
    let loaded = vec![0x60, 0x00];
    let hash = keccak256(&loaded).0;
    let mut reader = reader_with_account(TARGET, Some(hash), loaded.len() as u64);
    reader
        .codes
        .insert(hash, ConcreteRead::Present(loaded.clone()));
    let mut journal = ExecutionJournal::new(reader);
    assert_eq!(journal.account_code(TARGET).unwrap(), loaded);
    let staged = vec![0x60, 0x01, 0x00];
    journal.set_code(TARGET, staged.clone()).unwrap();
    assert_eq!(journal.account_code(TARGET).unwrap(), staged);
}

#[test]
fn code_access_rejects_missing_hash_row_size_and_hash_mismatch() {
    let missing_hash = ExecutionJournal::new(reader_with_account(TARGET, None, 1));
    assert!(matches!(
        missing_hash.account_code(TARGET),
        Err(JournalError::MissingCodeHash { .. })
    ));

    let bytes = vec![0x60, 0x00];
    let hash = keccak256(&bytes).0;
    let missing_row = ExecutionJournal::new(reader_with_account(TARGET, Some(hash), 2));
    assert!(matches!(
        missing_row.account_code(TARGET),
        Err(JournalError::ReferencedCodeMissing { .. })
    ));

    let mut size_reader = reader_with_account(TARGET, Some(hash), 3);
    size_reader
        .codes
        .insert(hash, ConcreteRead::Present(bytes.clone()));
    assert!(matches!(
        ExecutionJournal::new(size_reader).account_code(TARGET),
        Err(JournalError::CodeSizeMismatch { .. })
    ));

    let declared = [0x77; 32];
    let mut hash_reader = reader_with_account(TARGET, Some(declared), bytes.len() as u64);
    hash_reader
        .codes
        .insert(declared, ConcreteRead::Present(bytes));
    assert!(matches!(
        ExecutionJournal::new(hash_reader).account_code(TARGET),
        Err(JournalError::CodeHashMismatch { .. })
    ));

    let mut unavailable = reader_with_account(TARGET, Some(hash), 2);
    unavailable.code_error = Some(ConcreteReadError::Io("code read failed".into()));
    assert!(matches!(
        ExecutionJournal::new(unavailable).account_code(TARGET),
        Err(JournalError::State(ConcreteReadError::Io(_)))
    ));
}

#[test]
fn absent_and_existing_zero_code_do_not_read_code_rows() {
    let absent = ExecutionJournal::new(empty_reader());
    assert_eq!(absent.account_code(TARGET).unwrap(), Vec::<u8>::new());
    assert_eq!(absent.reader().code_reads.get(), 0);

    let existing = ExecutionJournal::new(reader_with_account(TARGET, Some([0x77; 32]), 0));
    assert_eq!(existing.account_code(TARGET).unwrap(), Vec::<u8>::new());
    assert_eq!(existing.reader().code_reads.get(), 0);
}

#[test]
fn host_preserves_transient_logs_code_hash_and_selfdestruct_failure() {
    let mut journal = ExecutionJournal::new(reader_with_account(TARGET, Some([0x77; 32]), 0));
    let transaction = ExecutionTransaction {
        position: FinalChainTransactionPosition::from(0_u32),
        hash: [0_u8; 32],
        sender: SENDER,
        receiver: Some(TARGET),
        nonce: FinalChainNonce::zero(),
        gas_price: ExecutionGasPrice::new(BigUint::default()),
        gas_limit: FinalChainGas::new(100_000),
        value: ExecutionValue::default(),
        input: Vec::new(),
        canonical_rlp: None,
        kind: ExecutionTransactionKind::Call,
    };
    let block = ExecutionBlockContext {
        period: FinalChainBlockNumber::new(300),
        author: [0_u8; 20],
        timestamp: 0,
        gas_limit: FinalChainGas::new(1_000_000),
        chain_id: 1,
        difficulty: BigUint::default(),
    };
    {
        let mut host = JournalHost::new(
            &mut journal,
            &BlockHashes,
            &block,
            &transaction,
            ExecutionProfile::new(false).gas_params(),
        );
        let key = U256::from(1_u8);
        host.tstore(Address::from(TARGET), key, U256::from(0x55_u8));
        assert_eq!(host.tload(Address::from(TARGET), key), U256::from(0x55_u8));
        host.log(Log::new_unchecked(
            Address::from(TARGET),
            vec![B256::from([0x22; 32])],
            vec![0x33].into(),
        ));
        assert_eq!(
            host.load_account_code_hash(Address::from(TARGET))
                .unwrap()
                .data,
            revm::primitives::KECCAK_EMPTY
        );
        assert_eq!(host.block_hash(300), Some(B256::ZERO));
        assert_eq!(host.block_hash(43), Some(B256::ZERO));
        assert_eq!(host.block_hash(44), Some(B256::from([44_u8; 32])));
        assert!(
            host.selfdestruct(Address::from(TARGET), Address::from(SENDER), false)
                .is_err()
        );
        assert_eq!(host.take_error(), Some(HostError::SelfDestructUnavailable));
    }
    assert_eq!(journal.logs()[0].topics, vec![[0x22; 32]]);
    assert_eq!(journal.logs()[0].data, vec![0x33]);
}

#[test]
fn extcodehash_uses_full_width_eip161_emptiness() {
    let subject = [0x99; 20];
    let mut code = vec![0x73];
    code.extend_from_slice(&subject);
    code.extend_from_slice(&[0x3f, 0x60, 0, 0x52, 0x60, 0x20, 0x60, 0, 0xf3]);
    let code_hash = keccak256(&code).0;
    let mut accounts = BTreeMap::new();
    accounts.insert(
        SENDER,
        ReaderAccount {
            nonce: FinalChainNonce::from_u64(1),
            balance: ConcreteAccountBalance::new(BigUint::from(1_000_000_u64)),
            storage_root: None,
            code_hash: None,
            code_size: 0,
        },
    );
    accounts.insert(
        TARGET,
        ReaderAccount {
            nonce: FinalChainNonce::from_u64(1),
            balance: ConcreteAccountBalance::default(),
            storage_root: None,
            code_hash: Some(code_hash),
            code_size: code.len() as u64,
        },
    );
    accounts.insert(
        subject,
        ReaderAccount {
            nonce: FinalChainNonce::zero(),
            balance: ConcreteAccountBalance::new(BigUint::from(1_u8) << 256_usize),
            storage_root: None,
            code_hash: None,
            code_size: 0,
        },
    );
    let mut codes = BTreeMap::new();
    codes.insert(code_hash, ConcreteRead::Present(code));
    let mut journal = ExecutionJournal::new(MemoryReader {
        accounts,
        storage: BTreeMap::new(),
        codes,
        code_error: None,
        code_reads: Cell::new(0),
    });
    let result = execute_top_level_call(
        &mut journal,
        &BlockHashes,
        &NoNative,
        &test_block(),
        &call_transaction(TARGET),
        EnvelopeRules { cornus: true },
        ExecutionProfile::new(false),
    )
    .unwrap();
    let TransactionExecutionResult::Executed(result) = result else {
        panic!("must execute")
    };
    assert_eq!(result.output, revm::primitives::KECCAK_EMPTY.to_vec());
}

#[test]
fn ef01_prefixes_remain_legacy_invalid_opcodes() {
    for code in [vec![0xef, 0x01], {
        let mut valid_7702_shape = vec![0xef, 0x01, 0x00];
        valid_7702_shape.extend_from_slice(&[0x44; 20]);
        valid_7702_shape
    }] {
        let code_hash = keccak256(&code).0;
        let mut accounts = BTreeMap::new();
        accounts.insert(
            SENDER,
            ReaderAccount {
                nonce: FinalChainNonce::from_u64(1),
                balance: ConcreteAccountBalance::new(BigUint::from(1_000_000_u64)),
                storage_root: None,
                code_hash: None,
                code_size: 0,
            },
        );
        accounts.insert(
            TARGET,
            ReaderAccount {
                nonce: FinalChainNonce::from_u64(1),
                balance: ConcreteAccountBalance::default(),
                storage_root: None,
                code_hash: Some(code_hash),
                code_size: code.len() as u64,
            },
        );
        let mut codes = BTreeMap::new();
        codes.insert(code_hash, ConcreteRead::Present(code));
        let mut journal = ExecutionJournal::new(MemoryReader {
            accounts,
            storage: BTreeMap::new(),
            codes,
            code_error: None,
            code_reads: Cell::new(0),
        });
        let result = execute_top_level_call(
            &mut journal,
            &BlockHashes,
            &NoNative,
            &test_block(),
            &call_transaction(TARGET),
            EnvelopeRules { cornus: true },
            ExecutionProfile::new(false),
        )
        .unwrap();
        let TransactionExecutionResult::Executed(result) = result else {
            panic!("must execute")
        };
        assert_eq!(
            result.status,
            CodeExecutionStatus::Failure(CodeExecutionError::InvalidOpcode(0xef))
        );
        assert_eq!(result.gas_used, FinalChainGas::new(100_000));
    }
}

#[test]
fn sstore_preserves_wide_gas_relations_and_writes_the_evm_word() {
    let mut reader = reader_with_account(TARGET, None, 0);
    reader.accounts.get_mut(&TARGET).unwrap().storage_root = Some([0x44; 32]);
    let key = ConcreteStorageKey([0_u8; 32]);
    let wide = BigUint::from(1_u8) << 256_usize;
    reader.storage.insert((TARGET, key), wide.to_bytes_be());
    let mut journal = ExecutionJournal::new(reader);
    let transaction = call_transaction(TARGET);
    let block = test_block();
    {
        let mut host = JournalHost::new(
            &mut journal,
            &BlockHashes,
            &block,
            &transaction,
            ExecutionProfile::new(false).gas_params(),
        );
        let result = host
            .sstore_skip_cold_load(Address::from(TARGET), U256::ZERO, U256::from(1_u8), false)
            .unwrap();
        assert!(result.data.is_original_eq_present());
        assert!(!result.data.is_original_eq_new());
        assert!(!result.data.is_original_zero());
        assert_eq!(host.take_error(), None);
    }
    assert_eq!(
        journal.ordinary_storage(TARGET, key).unwrap(),
        (wide, BigUint::from(1_u8))
    );
}
