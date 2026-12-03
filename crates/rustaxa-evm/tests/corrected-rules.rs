//! Isolated correction expectations from the approved frame and lifetime model.
//! These memory-only tests do not use the historical Go defects as an oracle.

use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use num_bigint::BigUint;
use revm::primitives::keccak256;
use rustaxa_evm::{
    contracts::{
        BlockHashRead, BlockHashReadError, CodeExecutionError, CodeExecutionStatus,
        ExecutedTransactionResult, ExecutionBlockContext, ExecutionGasPrice, ExecutionLog,
        ExecutionTransaction, ExecutionTransactionKind, ExecutionValue, NativeCallKind,
        NativeExecutionPort, NativeGasQuote, NativeInvocation, NativeInvocationResult,
        NativeJournalRead, NativePortError, NativeRawOperation, NativeRawValue, NativeStatus,
        StatelessInvocation, StatelessInvocationId, TransactionExecutionResult,
    },
    driver::{
        ExecutionDriverError, NativeAddressClassifier, PeriodConsensusSequence,
        execute_top_level_call, execute_top_level_call_with_native,
        execute_top_level_call_with_trace, execute_top_level_create,
        execute_top_level_create_with_native, execute_top_level_create_with_trace,
    },
    envelope::EnvelopeRules,
    falcon::{FALCON_VERIFY_ADDRESS, PreparedFalconCall},
    journal::ExecutionJournal,
    profile::{CorrectionStage, ExecutionProfile, InstructionPhase},
    simulation::{SimulationError, simulate_ordinary, simulate_with_native},
    trace::{TraceCollector, TraceEvent, TraceOpcodePhase},
    trace_runner::{
        StructuredTraceRunnerError, run_structured_trace, run_structured_trace_with_native,
    },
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
const CHILD: [u8; 20] = [0xcc; 20];
const SIBLING: [u8; 20] = [0xdd; 20];
const KEY: ConcreteStorageKey = ConcreteStorageKey([1; 32]);
const ZERO: [u8; 32] = [0; 32];
const RULES: EnvelopeRules = EnvelopeRules { cornus: true };

#[derive(Clone, Default)]
struct Reader {
    accounts: BTreeMap<[u8; 20], ConcreteAccount>,
    codes: BTreeMap<[u8; 32], Vec<u8>>,
    reads: Arc<AtomicUsize>,
}

impl Reader {
    fn funded() -> Self {
        let mut reader = Self::default();
        reader.accounts.insert(
            SENDER,
            ConcreteAccount {
                nonce: FinalChainNonce::from_u64(1),
                balance: ConcreteAccountBalance::new(BigUint::from(10_000_000_u64)),
                storage_root: None,
                code_hash: None,
                code_size: 0,
            },
        );
        reader
    }

    fn add_code(&mut self, address: [u8; 20], code: Vec<u8>) {
        let hash = keccak256(&code).0;
        self.accounts.insert(
            address,
            ConcreteAccount {
                nonce: FinalChainNonce::from_u64(1),
                balance: ConcreteAccountBalance::default(),
                storage_root: None,
                code_hash: Some(hash),
                code_size: code.len() as u64,
            },
        );
        self.codes.insert(hash, code);
    }
}

impl ConcreteStateRead for Reader {
    fn identity(&self) -> ConcreteStateIdentity {
        self.reads.fetch_add(1, Ordering::Relaxed);
        ConcreteStateIdentity {
            period: FinalChainBlockNumber::new(7),
            state_root: [0x44; 32],
        }
    }

    fn account(
        &self,
        address: [u8; 20],
    ) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError> {
        self.reads.fetch_add(1, Ordering::Relaxed);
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
        _: [u8; 20],
        _: ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        Ok(ConcreteRead::Absent)
    }

    fn code(&self, hash: [u8; 32]) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        Ok(self
            .codes
            .get(&hash)
            .cloned()
            .map_or(ConcreteRead::Absent, ConcreteRead::Present))
    }
}

struct NoExternal;
impl BlockHashRead for NoExternal {
    fn block_hash(&self, _: FinalChainBlockNumber) -> Result<[u8; 32], BlockHashReadError> {
        panic!("unexpected block hash read")
    }
}
impl NativeAddressClassifier for NoExternal {
    fn is_native_address(&self, _: FinalChainBlockNumber, _: [u8; 20]) -> bool {
        false
    }
}
struct UnusedPort;
impl NativeExecutionPort for UnusedPort {
    fn prepare(
        &mut self,
        _: &NativeInvocation,
        _: &dyn NativeJournalRead,
    ) -> Result<NativeGasQuote, NativePortError> {
        panic!("native preparation must not run")
    }
    fn invoke(
        &mut self,
        _: &NativeInvocation,
        _: NativeGasQuote,
        _: &dyn NativeJournalRead,
    ) -> Result<NativeInvocationResult, NativePortError> {
        panic!("native invocation must not run")
    }
}

fn profile(stage: CorrectionStage, phase: InstructionPhase) -> ExecutionProfile {
    ExecutionProfile::for_phase(phase).with_correction_stage(stage)
}
fn block() -> ExecutionBlockContext {
    ExecutionBlockContext {
        period: FinalChainBlockNumber::new(7),
        author: [0; 20],
        timestamp: 0,
        gas_limit: FinalChainGas::new(1_000_000),
        chain_id: 1,
        difficulty: BigUint::default(),
    }
}
fn transaction(create: bool) -> ExecutionTransaction {
    ExecutionTransaction {
        position: FinalChainTransactionPosition::from(0_u32),
        hash: [0x11; 32],
        sender: SENDER,
        receiver: (!create).then_some(PARENT),
        nonce: FinalChainNonce::from_u64(1),
        gas_price: ExecutionGasPrice::new(BigUint::from(1_u8)),
        gas_limit: FinalChainGas::new(500_000),
        value: ExecutionValue::new(BigUint::default()),
        input: Vec::new(),
        canonical_rlp: None,
        kind: if create {
            ExecutionTransactionKind::Create
        } else {
            ExecutionTransactionKind::Call
        },
    }
}
fn execute(
    journal: &mut ExecutionJournal<Reader>,
    tx: &ExecutionTransaction,
    phase: InstructionPhase,
) -> ExecutedTransactionResult {
    let run = if tx.kind == ExecutionTransactionKind::Create {
        execute_top_level_create
    } else {
        execute_top_level_call
    };
    let result = run(
        journal,
        &NoExternal,
        &NoExternal,
        &block(),
        tx,
        RULES,
        profile(journal.correction_stage(), phase),
    )
    .unwrap();
    let TransactionExecutionResult::Executed(result) = result else {
        panic!("funded test transaction rejected")
    };
    result
}

fn store(value: u8, opcode: u8) -> Vec<u8> {
    vec![0x60, value, 0x60, 1, opcode]
}
fn load_return(opcode: u8) -> Vec<u8> {
    vec![0x60, 1, opcode, 0x60, 0, 0x52, 0x60, 32, 0x60, 0, 0xf3]
}
fn call(address: [u8; 20], opcode: u8) -> Vec<u8> {
    let mut code = vec![0x60, 32, 0x60, 0, 0x60, 0, 0x60, 0];
    if opcode == 0xf1 || opcode == 0xf2 {
        code.extend([0x60, 0]);
    }
    code.push(0x73);
    code.extend(address);
    code.extend([0x62, 0x01, 0x86, 0xa0, opcode, 0x50]);
    code
}
fn slot_one() -> ConcreteStorageKey {
    let mut key = ZERO;
    key[31] = 1;
    ConcreteStorageKey(key)
}
fn word(value: u8) -> [u8; 32] {
    let mut word = ZERO;
    word[31] = value;
    word
}

fn integer_word(value: u64) -> [u8; 32] {
    let mut word = ZERO;
    word[24..].copy_from_slice(&value.to_be_bytes());
    word
}

fn return_data_copy(destination: [u8; 32], source: [u8; 32], length: [u8; 32]) -> Vec<u8> {
    let mut code = Vec::new();
    for value in [length, source, destination] {
        code.push(0x7f);
        code.extend(value);
    }
    code.extend([0x3e, 0]);
    code
}

#[path = "corrected_rules/falcon.rs"]
mod falcon;
#[path = "corrected_rules/journal_undo.rs"]
mod journal_undo;
#[path = "corrected_rules/profile_admission.rs"]
mod profile_admission;
#[path = "corrected_rules/return_data_copy.rs"]
mod return_data_copy;
#[path = "corrected_rules/selfdestruct_refund.rs"]
mod selfdestruct_refund;
#[path = "corrected_rules/slashing_stage.rs"]
mod slashing_stage;
#[path = "corrected_rules/transient_storage.rs"]
mod transient_storage;
