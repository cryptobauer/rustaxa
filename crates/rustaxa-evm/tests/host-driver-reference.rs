//! Journal-host and first complete top-level execution checks.

use std::{cell::Cell, collections::BTreeMap};

use num_bigint::BigUint;
use revm::{
    context_interface::Host,
    primitives::{Address, B256, Log, U256, keccak256},
};
use rustaxa_evm::{
    contracts::{
        BlockHashRead, BlockHashReadError, CodeExecutionError, CodeExecutionStatus,
        ExecutionBlockContext, ExecutionGasPrice, ExecutionTransaction, ExecutionTransactionKind,
        ExecutionValue, TransactionExecutionResult,
    },
    driver::{
        ExecutionDriverError, NativeAddressClassifier, execute_top_level_call,
        execute_top_level_create,
    },
    envelope::EnvelopeRules,
    host::{HostError, JournalHost},
    journal::{ExecutionJournal, JournalError},
    profile::ExecutionProfile,
};
use rustaxa_types::{
    FinalChainBlockNumber, FinalChainGas, FinalChainNonce, FinalChainTransactionPosition,
    concrete_state::{
        ConcreteAccount, ConcreteAccountBalance, ConcreteAccountRecord, ConcreteRead,
        ConcreteReadError, ConcreteStateIdentity, ConcreteStateRead, ConcreteStorageKey,
    },
};

const SENDER: [u8; 20] = [0xaa; 20];
const TARGET: [u8; 20] = [0xbb; 20];

#[derive(Clone)]
struct ReaderAccount {
    nonce: FinalChainNonce,
    balance: ConcreteAccountBalance,
    storage_root: Option<[u8; 32]>,
    code_hash: Option<[u8; 32]>,
    code_size: u64,
}

struct MemoryReader {
    accounts: BTreeMap<[u8; 20], ReaderAccount>,
    storage: BTreeMap<([u8; 20], ConcreteStorageKey), Vec<u8>>,
    codes: BTreeMap<[u8; 32], ConcreteRead<Vec<u8>>>,
    code_error: Option<ConcreteReadError>,
    code_reads: Cell<usize>,
}

impl ConcreteStateRead for MemoryReader {
    fn identity(&self) -> ConcreteStateIdentity {
        ConcreteStateIdentity {
            period: FinalChainBlockNumber::new(1),
            state_root: [0x44; 32],
        }
    }

    fn account(
        &self,
        address: [u8; 20],
    ) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError> {
        let Some(account) = self.accounts.get(&address) else {
            return Ok(ConcreteRead::Absent);
        };
        Ok(ConcreteRead::Present(ConcreteAccountRecord {
            account: ConcreteAccount {
                nonce: account.nonce.clone(),
                balance: account.balance.clone(),
                storage_root: account.storage_root,
                code_hash: account.code_hash,
                code_size: account.code_size,
            },
            physical_rlp: vec![0xc0],
        }))
    }

    fn storage(
        &self,
        address: [u8; 20],
        key: ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        Ok(self
            .storage
            .get(&(address, key))
            .cloned()
            .map_or(ConcreteRead::Absent, ConcreteRead::Present))
    }

    fn code(&self, hash: [u8; 32]) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        self.code_reads.set(self.code_reads.get() + 1);
        if let Some(error) = &self.code_error {
            return Err(error.clone());
        }
        Ok(self
            .codes
            .get(&hash)
            .cloned()
            .unwrap_or(ConcreteRead::Absent))
    }
}

struct BlockHashes;

struct NoNative;

impl NativeAddressClassifier for NoNative {
    fn is_native_address(&self, _period: FinalChainBlockNumber, _address: [u8; 20]) -> bool {
        false
    }
}

impl BlockHashRead for BlockHashes {
    fn block_hash(&self, number: FinalChainBlockNumber) -> Result<[u8; 32], BlockHashReadError> {
        Ok([number.as_u64() as u8; 32])
    }
}

#[test]
fn create_executes_initcode_storage_and_installs_runtime() {
    let runtime = hex::decode("600160005500").unwrap();
    let initcode = hex::decode("602a6000556006601160003960066000f3600160005500").unwrap();
    let mut accounts = BTreeMap::new();
    accounts.insert(
        SENDER,
        ReaderAccount {
            nonce: FinalChainNonce::zero(),
            balance: ConcreteAccountBalance::new(BigUint::from(1_000_000_u64)),
            storage_root: None,
            code_hash: None,
            code_size: 0,
        },
    );
    let mut journal = ExecutionJournal::new(MemoryReader {
        accounts,
        storage: BTreeMap::new(),
        codes: BTreeMap::new(),
        code_error: None,
        code_reads: Cell::new(0),
    });
    let transaction = ExecutionTransaction {
        position: FinalChainTransactionPosition::from(0_u32),
        hash: [0x55; 32],
        sender: SENDER,
        receiver: None,
        nonce: FinalChainNonce::zero(),
        gas_price: ExecutionGasPrice::new(BigUint::from(1_u8)),
        gas_limit: FinalChainGas::new(100_000),
        value: ExecutionValue::default(),
        input: initcode,
        canonical_rlp: None,
        kind: ExecutionTransactionKind::Create,
    };
    let result = execute_top_level_create(
        &mut journal,
        &BlockHashes,
        &NoNative,
        &ExecutionBlockContext {
            period: FinalChainBlockNumber::new(1),
            author: [0_u8; 20],
            timestamp: 0,
            gas_limit: FinalChainGas::new(1_000_000),
            chain_id: 1,
            difficulty: BigUint::default(),
        },
        &transaction,
        EnvelopeRules { cornus: true },
        ExecutionProfile::new(false),
    )
    .unwrap();
    let TransactionExecutionResult::Executed(result) = result else {
        panic!("must execute")
    };
    assert_eq!(result.status, CodeExecutionStatus::Success);
    let created = result.attempted_contract_address.unwrap();
    let metadata = journal.account_metadata(created).unwrap();
    assert_eq!(metadata.nonce, FinalChainNonce::from_u64(1));
    assert_eq!(metadata.code_size, runtime.len() as u64);
    assert_eq!(journal.account_code(created).unwrap(), runtime);
    assert_eq!(
        journal
            .ordinary_storage(created, ConcreteStorageKey([0_u8; 32]))
            .unwrap()
            .1,
        BigUint::from(42_u8)
    );
}

fn reader_with_account(
    address: [u8; 20],
    code_hash: Option<[u8; 32]>,
    code_size: u64,
) -> MemoryReader {
    let mut reader = empty_reader();
    reader.accounts.insert(
        address,
        ReaderAccount {
            nonce: FinalChainNonce::from_u64(1),
            balance: ConcreteAccountBalance::default(),
            storage_root: None,
            code_hash,
            code_size,
        },
    );
    reader
}

fn journal_with_program_and_unavailable_target(
    parent: Vec<u8>,
    unavailable_hash: [u8; 32],
) -> ExecutionJournal<MemoryReader> {
    let parent_address = [0xcc; 20];
    let parent_hash = keccak256(&parent).0;
    let mut reader = empty_reader();
    reader.accounts.insert(
        SENDER,
        ReaderAccount {
            nonce: FinalChainNonce::from_u64(1),
            balance: ConcreteAccountBalance::new(BigUint::from(1_000_000_u64)),
            storage_root: None,
            code_hash: None,
            code_size: 0,
        },
    );
    reader.accounts.insert(
        parent_address,
        ReaderAccount {
            nonce: FinalChainNonce::from_u64(1),
            balance: ConcreteAccountBalance::default(),
            storage_root: None,
            code_hash: Some(parent_hash),
            code_size: parent.len() as u64,
        },
    );
    reader.accounts.insert(
        TARGET,
        ReaderAccount {
            nonce: FinalChainNonce::from_u64(1),
            balance: ConcreteAccountBalance::default(),
            storage_root: None,
            code_hash: Some(unavailable_hash),
            code_size: 1,
        },
    );
    reader
        .codes
        .insert(parent_hash, ConcreteRead::Present(parent));
    ExecutionJournal::new(reader)
}

fn call_program(target: [u8; 20], value: u8) -> Vec<u8> {
    let mut code = hex::decode("6000600060006000").unwrap();
    code.extend_from_slice(&[0x60, value, 0x73]);
    code.extend_from_slice(&target);
    code.extend_from_slice(&[0x61, 0x03, 0xe8, 0xf1, 0x00]);
    code
}

fn chain_address(index: usize) -> [u8; 20] {
    let mut address = [0xdd; 20];
    address[12..].copy_from_slice(&(index as u64).to_be_bytes());
    address
}

fn empty_reader() -> MemoryReader {
    MemoryReader {
        accounts: BTreeMap::new(),
        storage: BTreeMap::new(),
        codes: BTreeMap::new(),
        code_error: None,
        code_reads: Cell::new(0),
    }
}

fn test_block() -> ExecutionBlockContext {
    ExecutionBlockContext {
        period: FinalChainBlockNumber::new(1),
        author: [0_u8; 20],
        timestamp: 0,
        gas_limit: FinalChainGas::new(1_000_000),
        chain_id: 1,
        difficulty: BigUint::default(),
    }
}

fn call_transaction(receiver: [u8; 20]) -> ExecutionTransaction {
    ExecutionTransaction {
        position: FinalChainTransactionPosition::from(0_u32),
        hash: [0x11; 32],
        sender: SENDER,
        receiver: Some(receiver),
        nonce: FinalChainNonce::from_u64(1),
        gas_price: ExecutionGasPrice::new(BigUint::from(1_u8)),
        gas_limit: FinalChainGas::new(100_000),
        value: ExecutionValue::default(),
        input: Vec::new(),
        canonical_rlp: None,
        kind: ExecutionTransactionKind::Call,
    }
}

#[cfg(feature = "synthetic-fixtures")]
#[test]
fn ordinary_nonzero_metadata_probe_observes_real_driver_routes() {
    for (value, target_present, sender_balance, failed) in [
        (1_u64, true, 50_u64, false),
        (1, false, 50, false),
        (0, true, 50, false),
        (0, false, 50, false),
        (100, true, 50, true),
    ] {
        let mut accounts = BTreeMap::new();
        accounts.insert(
            SENDER,
            ReaderAccount {
                nonce: FinalChainNonce::from_u64(1),
                balance: ConcreteAccountBalance::new(BigUint::from(sender_balance)),
                storage_root: None,
                code_hash: None,
                code_size: 0,
            },
        );
        if target_present {
            accounts.insert(
                TARGET,
                ReaderAccount {
                    nonce: FinalChainNonce::zero(),
                    balance: ConcreteAccountBalance::default(),
                    storage_root: None,
                    code_hash: None,
                    code_size: 0,
                },
            );
        }
        let mut journal = ExecutionJournal::new(MemoryReader {
            accounts,
            storage: BTreeMap::new(),
            codes: BTreeMap::new(),
            code_error: None,
            code_reads: Cell::new(0),
        });
        let mut tx = call_transaction(TARGET);
        tx.gas_price = ExecutionGasPrice::new(BigUint::default());
        tx.value = ExecutionValue::new(BigUint::from(value));
        rustaxa_evm::journal::duration_journal_arm(65_536).unwrap();
        let result = execute_top_level_call(
            &mut journal,
            &BlockHashes,
            &NoNative,
            &test_block(),
            &tx,
            EnvelopeRules { cornus: true },
            ExecutionProfile::new(false),
        )
        .unwrap();
        let events = rustaxa_evm::journal::duration_journal_take().unwrap();
        let markers = events
            .iter()
            .filter(|event| event.kind.starts_with("ordinary_probe_"))
            .collect::<Vec<_>>();
        if value == 0 {
            assert!(markers.is_empty());
        } else {
            let mut expected = vec![
                "ordinary_probe_entry",
                "ordinary_probe_begin",
                "ordinary_probe_end",
                "ordinary_probe_terminal",
            ];
            if failed {
                expected.push("ordinary_probe_failed");
            }
            assert_eq!(
                markers.iter().map(|event| event.kind).collect::<Vec<_>>(),
                expected
            );
            assert!(markers.iter().all(|event| event.address == TARGET));
            assert!(events.iter().any(|event| event.kind == "transfer_decision"));
            if failed {
                assert!(matches!(
                    result,
                    TransactionExecutionResult::ConsensusFailure(_)
                ));
            }
        }
    }
}

#[path = "host_driver_reference/call_preentry.rs"]
mod call_preentry;
#[path = "host_driver_reference/host_state.rs"]
mod host_state;
