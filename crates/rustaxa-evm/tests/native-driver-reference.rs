//! Driver/native boundary checks for explicit opt-in consensus-native routing.
//!
//! A scripted consensus port isolates frame bookkeeping. Pinned Go fixtures
//! additionally cover stateless primitive/frame integration and RETURNDATACOPY
//! ordering. These tests do not register any production route.

use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use num_bigint::BigUint;
use revm::primitives::keccak256;
use rustaxa_evm::{
    contracts::{
        BlockHashRead, BlockHashReadError, CodeExecutionError, CodeExecutionStatus,
        ExecutionBlockContext, ExecutionGasPrice, ExecutionTransaction, ExecutionTransactionKind,
        ExecutionValue, NativeContractFailure, NativeExecutionPort, NativeGasQuote,
        NativeInvocation, NativeInvocationResult, NativeJournalRead, NativeOutcome,
        NativePortError, NativeStatus, TransactionExecutionResult,
    },
    driver::{
        ExecutionDriverError, NativeAddressClassifier, PeriodConsensusSequence,
        execute_top_level_call_with_native, execute_top_level_create_with_native,
    },
    envelope::EnvelopeRules,
    journal::ExecutionJournal,
    profile::ExecutionProfile,
    simulation::{SimulationError, simulate_with_native},
};
use rustaxa_types::{
    FinalChainBlockNumber, FinalChainGas, FinalChainNonce, FinalChainTransactionPosition,
    concrete_state::{
        ConcreteAccount, ConcreteAccountBalance, ConcreteAccountRecord, ConcreteRead,
        ConcreteReadError, ConcreteStateIdentity, ConcreteStateRead, ConcreteStorageKey,
    },
};

const SENDER: [u8; 20] = [0xaa; 20];
const PARENT: [u8; 20] = [0xbb; 20];
const NATIVE: [u8; 20] = [0xcc; 20];

struct Reader {
    accounts: BTreeMap<[u8; 20], ConcreteAccount>,
    codes: BTreeMap<[u8; 32], Vec<u8>>,
    code_reads: Arc<AtomicUsize>,
}

impl ConcreteStateRead for Reader {
    fn identity(&self) -> ConcreteStateIdentity {
        ConcreteStateIdentity {
            period: FinalChainBlockNumber::new(7),
            state_root: [0x44; 32],
        }
    }

    fn account(
        &self,
        address: [u8; 20],
    ) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError> {
        Ok(self
            .accounts
            .get(&address)
            .cloned()
            .map_or(ConcreteRead::Absent, |account| {
                ConcreteRead::Present(ConcreteAccountRecord {
                    account,
                    physical_rlp: vec![0xc0],
                })
            }))
    }

    fn storage(
        &self,
        _address: [u8; 20],
        _key: ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        Ok(ConcreteRead::Absent)
    }

    fn code(&self, hash: [u8; 32]) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        self.code_reads.fetch_add(1, Ordering::Relaxed);
        Ok(self
            .codes
            .get(&hash)
            .cloned()
            .map_or(ConcreteRead::Absent, ConcreteRead::Present))
    }
}

struct NoHistory;

impl BlockHashRead for NoHistory {
    fn block_hash(&self, _number: FinalChainBlockNumber) -> Result<[u8; 32], BlockHashReadError> {
        unreachable!("test bytecode does not execute BLOCKHASH")
    }
}

struct AddressSet(Vec<[u8; 20]>);

impl NativeAddressClassifier for AddressSet {
    fn is_native_address(&self, _period: FinalChainBlockNumber, address: [u8; 20]) -> bool {
        self.0.contains(&address)
    }
}

struct ScriptedPort {
    required_gas: FinalChainGas,
    result: NativeInvocationResult,
    invocations: Mutex<Vec<NativeInvocation>>,
}

impl ScriptedPort {
    fn completed(status: NativeStatus, output: Vec<u8>) -> Self {
        Self {
            required_gas: FinalChainGas::new(20),
            result: NativeInvocationResult::Completed(NativeOutcome {
                status,
                gas_used: FinalChainGas::new(20),
                output,
                account_mutations: Vec::new(),
                raw_mutations: Vec::new(),
                logs: Vec::new(),
                diagnostic: None,
            }),
            invocations: Mutex::new(Vec::new()),
        }
    }

    fn insufficient(required_gas: u64) -> Self {
        Self {
            required_gas: FinalChainGas::new(required_gas),
            result: NativeInvocationResult::InsufficientGas {
                required_gas: FinalChainGas::new(required_gas),
            },
            invocations: Mutex::new(Vec::new()),
        }
    }
}

impl NativeExecutionPort for ScriptedPort {
    fn prepare(
        &mut self,
        invocation: &NativeInvocation,
        _journal: &dyn NativeJournalRead,
    ) -> Result<NativeGasQuote, NativePortError> {
        Ok(NativeGasQuote {
            invocation: invocation.id,
            required_gas: self.required_gas,
        })
    }

    fn invoke(
        &mut self,
        invocation: &NativeInvocation,
        _quote: NativeGasQuote,
        _journal: &dyn NativeJournalRead,
    ) -> Result<NativeInvocationResult, NativePortError> {
        self.invocations.lock().unwrap().push(invocation.clone());
        Ok(self.result.clone())
    }
}

/// Observes lifetime and fresh sequence behavior, not native business parity.
struct DisposablePort<'a> {
    inner: ScriptedPort,
    dropped: &'a AtomicUsize,
    fail: bool,
}

impl Drop for DisposablePort<'_> {
    fn drop(&mut self) {
        self.dropped.fetch_add(1, Ordering::Relaxed);
    }
}

impl NativeExecutionPort for DisposablePort<'_> {
    fn prepare(
        &mut self,
        invocation: &NativeInvocation,
        journal: &dyn NativeJournalRead,
    ) -> Result<NativeGasQuote, NativePortError> {
        assert_eq!(
            invocation.id.sequence, 0,
            "probe must start a fresh sequence"
        );
        if self.fail {
            return Err(NativePortError::Infrastructure("fixture failure".into()));
        }
        self.inner.prepare(invocation, journal)
    }

    fn invoke(
        &mut self,
        invocation: &NativeInvocation,
        quote: NativeGasQuote,
        journal: &dyn NativeJournalRead,
    ) -> Result<NativeInvocationResult, NativePortError> {
        self.inner.invoke(invocation, quote, journal)
    }
}

#[test]
fn native_simulation_consumes_fresh_sessions_on_success_and_failure() {
    let reader = Reader {
        accounts: BTreeMap::from([(
            SENDER,
            ConcreteAccount {
                nonce: FinalChainNonce::from_u64(9),
                balance: ConcreteAccountBalance::new(BigUint::from(1_000_000_u64)),
                storage_root: None,
                code_hash: None,
                code_size: 0,
            },
        )]),
        codes: BTreeMap::new(),
        code_reads: Arc::new(AtomicUsize::new(0)),
    };
    let before = reader.accounts.clone();
    let dropped = AtomicUsize::new(0);
    let opened = AtomicUsize::new(0);
    let request = transaction(NATIVE, ExecutionValue::new(BigUint::from(5_u8)));
    let run = |context: &ExecutionBlockContext, fail: bool| {
        simulate_with_native(
            &reader,
            &NoHistory,
            &AddressSet(vec![NATIVE]),
            &AddressSet(vec![NATIVE]),
            |identity| {
                assert_eq!(identity, reader.identity());
                opened.fetch_add(1, Ordering::Relaxed);
                Ok(DisposablePort {
                    inner: ScriptedPort::completed(NativeStatus::Success, vec![0xab]),
                    dropped: &dropped,
                    fail,
                })
            },
            context,
            &request,
            EnvelopeRules { cornus: true },
            ExecutionProfile::new(false),
        )
    };
    let first = run(&block(), false).unwrap();
    assert_eq!(first, run(&block(), false).unwrap());
    let TransactionExecutionResult::Executed(result) = first.execution else {
        panic!("stored nonce must replace supplied stale nonce");
    };
    assert_eq!(result.output, vec![0xab]);
    assert!(matches!(
        run(&block(), true),
        Err(SimulationError::Execution(_))
    ));
    assert_eq!(opened.load(Ordering::Relaxed), 3);
    assert_eq!(dropped.load(Ordering::Relaxed), 3);
    let mut wrong_period = block();
    wrong_period.period = FinalChainBlockNumber::new(8);
    assert!(matches!(
        run(&wrong_period, false),
        Err(SimulationError::StatePeriodMismatch { .. })
    ));
    assert_eq!(opened.load(Ordering::Relaxed), 3);
    assert_eq!(reader.accounts, before);
    assert_eq!(request.nonce, FinalChainNonce::from_u64(1));
}

fn journal_without_parent() -> ExecutionJournal<Reader> {
    ExecutionJournal::new(Reader {
        accounts: BTreeMap::from([(
            SENDER,
            ConcreteAccount {
                nonce: FinalChainNonce::from_u64(1),
                balance: ConcreteAccountBalance::new(BigUint::from(1_000_000_u64)),
                storage_root: None,
                code_hash: None,
                code_size: 0,
            },
        )]),
        codes: BTreeMap::new(),
        code_reads: Arc::new(AtomicUsize::new(0)),
    })
}

fn journal_with_parent(code: Vec<u8>) -> ExecutionJournal<Reader> {
    journal_with_parent_balance(code, BigUint::from(1_000_000_u64))
}

fn journal_with_parent_balance(code: Vec<u8>, sender_balance: BigUint) -> ExecutionJournal<Reader> {
    ExecutionJournal::new(reader_with_parent_balance(code, sender_balance))
}

fn reader_with_parent_balance(code: Vec<u8>, sender_balance: BigUint) -> Reader {
    let hash = keccak256(&code).0;
    Reader {
        accounts: BTreeMap::from([
            (
                SENDER,
                ConcreteAccount {
                    nonce: FinalChainNonce::from_u64(1),
                    balance: ConcreteAccountBalance::new(sender_balance),
                    storage_root: None,
                    code_hash: None,
                    code_size: 0,
                },
            ),
            (
                PARENT,
                ConcreteAccount {
                    nonce: FinalChainNonce::from_u64(1),
                    balance: ConcreteAccountBalance::default(),
                    storage_root: None,
                    code_hash: Some(hash),
                    code_size: code.len() as u64,
                },
            ),
        ]),
        codes: BTreeMap::from([(hash, code)]),
        code_reads: Arc::new(AtomicUsize::new(0)),
    }
}

fn parent_call_then_return_memory(target: [u8; 20]) -> Vec<u8> {
    let mut code =
        hex::decode("60ee60005360ee60015360ee60025360ee60035360026000600060006000").unwrap();
    code.push(0x73);
    code.extend_from_slice(&target);
    code.extend_from_slice(&[
        0x61, 0x03, 0xe8, 0xf1, 0x50, 0x3d, 0x60, 0x00, 0x60, 0x04, 0x3e, 0x60, 0x08, 0x60, 0x00,
        0xf3,
    ]);
    code
}

fn parent_call_then_stop(target: [u8; 20], value: u8, revert: bool) -> Vec<u8> {
    let mut code = hex::decode("6000600060006000").unwrap();
    code.extend_from_slice(&[0x60, value, 0x73]);
    code.extend_from_slice(&target);
    code.extend_from_slice(&[0x61, 0x03, 0xe8, 0xf1, 0x50]);
    if revert {
        code.extend_from_slice(&[0x60, 0x00, 0x60, 0x00, 0xfd]);
    } else {
        code.push(0x00);
    }
    code
}

fn parent_delegate_then_stop(target: [u8; 20]) -> Vec<u8> {
    let mut code = hex::decode("6000600060006000").unwrap();
    code.push(0x73);
    code.extend_from_slice(&target);
    code.extend_from_slice(&[0x61, 0x03, 0xe8, 0xf4, 0x50, 0x00]);
    code
}

fn chain_address(index: usize) -> [u8; 20] {
    let mut address = [0xdd; 20];
    address[12..].copy_from_slice(&(index as u64).to_be_bytes());
    address
}

fn transaction(receiver: [u8; 20], value: ExecutionValue) -> ExecutionTransaction {
    ExecutionTransaction {
        position: FinalChainTransactionPosition::from(3_u32),
        hash: [0x11; 32],
        sender: SENDER,
        receiver: Some(receiver),
        nonce: FinalChainNonce::from_u64(1),
        gas_price: ExecutionGasPrice::new(BigUint::from(1_u8)),
        gas_limit: FinalChainGas::new(100_000),
        value,
        input: Vec::new(),
        canonical_rlp: None,
        kind: ExecutionTransactionKind::Call,
    }
}

fn block() -> ExecutionBlockContext {
    ExecutionBlockContext {
        period: FinalChainBlockNumber::new(7),
        author: [0_u8; 20],
        timestamp: 0,
        gas_limit: FinalChainGas::new(1_000_000),
        chain_id: 1,
        difficulty: BigUint::default(),
    }
}

fn primitive_address(number: u8) -> [u8; 20] {
    let mut address = [0; 20];
    address[19] = number;
    address
}

#[path = "native_driver_reference/owner_registry.rs"]
mod owner_registry;
#[path = "../../rustaxa-storage/src/test_paths.rs"]
mod test_paths;

#[path = "native_driver_reference/consensus_frames.rs"]
mod consensus_frames;
#[path = "native_driver_reference/input_aliases.rs"]
mod input_aliases;
#[path = "native_driver_reference/stateless_frames.rs"]
mod stateless_frames;
