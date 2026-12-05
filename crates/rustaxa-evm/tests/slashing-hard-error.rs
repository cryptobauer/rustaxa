//! Independent hard-error checks through the real consensus native port.
//! Lifecycle checks cover concrete staging; FinalChain publication has a separate owner test.

use k256::ecdsa::signature::hazmat::PrehashSigner;
use num_bigint::BigUint;
use revm::primitives::keccak256;
use rlp::RlpStream;
use rustaxa_consensus::FinalChain;
use rustaxa_evm::{
    contracts::*,
    driver::{
        ExecutionDriverError, NativeAddressClassifier, PeriodConsensusSequence,
        execute_top_level_call_with_native, execute_top_level_create_with_native,
    },
    envelope::EnvelopeRules,
    journal::{ExecutionJournal, JournalAccountOperation, JournalWritePlan},
    native::{NativeAdapterError, invoke_native},
    profile::{CorrectionStage, ExecutionProfile},
};
use rustaxa_storage::{
    ConcreteAccountMutation, ConcreteCodeInsertion, ConcreteCommitApproval, ConcreteStateLifecycle,
    ConcreteStateMutationBatch, ConcreteStorageMutation, Config, Storage,
};
use rustaxa_types::{
    FinalChainBlockNumber, FinalChainNonce, FinalChainRewardsConfig, GenesisDposConfig,
    codec::rlp::concrete_lifecycle::*, concrete_lifecycle::*, concrete_state::*,
};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

#[allow(
    dead_code,
    reason = "This test uses a subset of the shared native fixtures."
)]
#[path = "support/mixed_native.rs"]
mod mixed_native;
#[path = "../../rustaxa-storage/src/test_paths.rs"]
mod test_paths;

#[path = "support/system_execution.rs"]
mod system_execution;

const SENDER: [u8; 20] = [0xaa; 20];
const PARENT: [u8; 20] = [0xbb; 20];
const PREFIX: [u8; 20] = [0xcc; 20];
const SUFFIX: [u8; 20] = [0xdd; 20];
const SLASH: [u8; 20] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xee,
];
const STAGE: CorrectionStage = CorrectionStage::SlashingHardError;
const RULES: EnvelopeRules = EnvelopeRules { cornus: true };

#[derive(Clone, Default)]
struct Reader {
    accounts: BTreeMap<[u8; 20], ConcreteAccount>,
    codes: BTreeMap<[u8; 32], Vec<u8>>,
    reads: Arc<AtomicUsize>,
}
impl Reader {
    fn funded() -> Self {
        let mut result = Self::default();
        result.accounts.insert(SENDER, account(1, 10_000_000));
        result.accounts.insert(SLASH, account(1, 0));
        result
    }
    fn add_code(&mut self, address: [u8; 20], code: Vec<u8>) {
        let hash = keccak256(&code).0;
        let mut value = account(1, 0);
        value.code_hash = Some(hash);
        value.code_size = code.len() as u64;
        self.accounts.insert(address, value);
        self.codes.insert(hash, code);
    }
}
impl ConcreteStateRead for Reader {
    fn identity(&self) -> ConcreteStateIdentity {
        self.reads.fetch_add(1, Ordering::Relaxed);
        ConcreteStateIdentity {
            period: 0.into(),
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
            .map_or(ConcreteRead::Absent, |value| {
                ConcreteRead::Present(record(value))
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
fn account(nonce: u64, balance: u64) -> ConcreteAccount {
    ConcreteAccount {
        nonce: nonce.into(),
        balance: ConcreteAccountBalance::new(balance.into()),
        storage_root: None,
        code_hash: None,
        code_size: 0,
    }
}
fn record(value: ConcreteAccount) -> ConcreteAccountRecord {
    let mut raw = RlpStream::new_list(5);
    let balance = if value.balance.value() == &BigUint::default() {
        vec![]
    } else {
        value.balance.value().to_bytes_be()
    };
    raw.append(&value.nonce.to_bytes()).append(&balance);
    if let Some(root) = value.storage_root {
        raw.append(&root.as_slice());
    } else {
        raw.append_empty_data();
    }
    if let Some(hash) = value.code_hash {
        raw.append(&hash.as_slice());
    } else {
        raw.append_empty_data();
    }
    raw.append(&value.code_size);
    ConcreteAccountRecord {
        account: value,
        physical_rlp: raw.out().to_vec(),
    }
}
struct External;
impl BlockHashRead for External {
    fn block_hash(&self, _: FinalChainBlockNumber) -> Result<[u8; 32], BlockHashReadError> {
        panic!("unexpected block hash read")
    }
}
impl NativeAddressClassifier for External {
    fn is_native_address(&self, _: FinalChainBlockNumber, address: [u8; 20]) -> bool {
        address == SLASH
    }
}
fn block() -> ExecutionBlockContext {
    ExecutionBlockContext {
        period: 1.into(),
        author: [0; 20],
        timestamp: 1,
        gas_limit: 1_000_000.into(),
        chain_id: 666,
        difficulty: BigUint::default(),
    }
}
fn profile(stage: CorrectionStage) -> ExecutionProfile {
    ExecutionProfile::new(false).with_correction_stage(stage)
}
fn tx(address: [u8; 20], nonce: u64, input: Vec<u8>) -> ExecutionTransaction {
    ExecutionTransaction {
        position: (nonce as u32 - 1).into(),
        hash: [nonce as u8; 32],
        sender: SENDER,
        receiver: Some(address),
        nonce: nonce.into(),
        gas_price: ExecutionGasPrice::new(1_u8.into()),
        gas_limit: 150_000.into(),
        value: ExecutionValue::default(),
        input,
        canonical_rlp: None,
        kind: ExecutionTransactionKind::Call,
    }
}
fn invocation(input: Vec<u8>, gas: u64) -> NativeInvocation {
    NativeInvocation {
        id: NativeInvocationId {
            transaction: 0.into(),
            sequence: 0,
        },
        period: 1.into(),
        depth: 0,
        kind: NativeCallKind::Call,
        is_static: false,
        caller: SENDER,
        contract: SLASH,
        state_address: SLASH,
        value: ExecutionValue::default(),
        input,
        supplied_gas: gas.into(),
    }
}
fn scratch(name: &str) -> PathBuf {
    crate::test_paths::new_path(&format!("slashing-hard-error-{name}"))
}
struct Owner {
    chain: FinalChain,
    storage: Arc<Storage>,
    path: PathBuf,
}
impl Owner {
    fn new() -> Self {
        let path = scratch("native");
        let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
        let chain = FinalChain::new_with_rewards_config(
            storage.clone(),
            1_000_000.into(),
            0,
            vec![],
            vec![],
            GenesisDposConfig::default(),
            FinalChainRewardsConfig {
                cornus_period: FinalChainBlockNumber::GENESIS,
                ..Default::default()
            },
        )
        .unwrap()
        .with_correction_stage(STAGE);
        Self {
            chain,
            storage,
            path,
        }
    }
}
impl Drop for Owner {
    fn drop(&mut self) {
        let _ = &self.storage;
        std::fs::remove_dir_all(&self.path).unwrap();
    }
}
// Fields have the approved vote and sortition widths; zero signatures are semantic failures.
fn vote(sortition: &[u8], block: u8) -> Vec<u8> {
    let mut out = RlpStream::new_list(3);
    out.append(&vec![block; 32])
        .append(&sortition)
        .append(&vec![0_u8; 65]);
    out.out().to_vec()
}
fn sortition() -> Vec<u8> {
    let mut out = RlpStream::new_list(4);
    out.append(&1_u64)
        .append(&2_u32)
        .append(&4_u32)
        .append(&vec![0_u8; 80]);
    out.out().to_vec()
}
fn abi(a: &[u8], b: &[u8]) -> Vec<u8> {
    fn word(value: usize) -> [u8; 32] {
        let mut out = [0; 32];
        out[24..].copy_from_slice(&(value as u64).to_be_bytes());
        out
    }
    let padded = |size: usize| size.div_ceil(32) * 32;
    let mut out = vec![0xfa, 0xc7, 0xc9, 0x4a];
    out.extend_from_slice(&word(64));
    out.extend_from_slice(&word(96 + padded(a.len())));
    for value in [a, b] {
        out.extend_from_slice(&word(value.len()));
        out.extend_from_slice(value);
        out.resize(out.len() + padded(value.len()) - value.len(), 0);
    }
    out
}
fn malformed_inputs() -> Vec<Vec<u8>> {
    let good = vote(&sortition(), 1);
    let bad_sortition = vote(&[0xc0], 2);
    vec![
        abi(&[0xc0], &good),
        abi(&good, &[0xc0]),
        abi(&bad_sortition, &good),
        abi(&good, &bad_sortition),
    ]
}
fn assert_hard(error: NativeAdapterError) {
    assert!(matches!(
        error,
        NativeAdapterError::Port(NativePortError::MalformedNestedSlashingProof(_))
    ));
}
fn run<
    R: rustaxa_types::concrete_state::execution::ConcreteExecutionRead,
    P: NativeExecutionPort,
>(
    journal: &mut ExecutionJournal<R>,
    port: &mut P,
    sequence: &mut PeriodConsensusSequence,
    transaction: &ExecutionTransaction,
) -> Result<TransactionExecutionResult, ExecutionDriverError> {
    execute_top_level_call_with_native(
        journal,
        &External,
        &External,
        &External,
        port,
        sequence,
        &block(),
        transaction,
        RULES,
        profile(STAGE),
    )
}
fn completed(value: TransactionExecutionResult) -> ExecutedTransactionResult {
    let TransactionExecutionResult::Executed(value) = value else {
        panic!("transaction must execute")
    };
    value
}

#[test]
fn actual_adapter_hard_error_and_action_gas_precedence() {
    let owner = Owner::new();
    for input in malformed_inputs() {
        let mut journal = ExecutionJournal::new_with_correction_stage(Reader::funded(), STAGE);
        let mut port = mixed_native::MixedNativeExecutionPort::new(
            owner
                .chain
                .begin_native_session(1.into(), 0.into())
                .unwrap(),
        );
        let low =
            invoke_native(&mut journal, &mut port, &invocation(input.clone(), 19_999)).unwrap();
        assert_eq!(
            low.status,
            CodeExecutionStatus::Failure(CodeExecutionError::OutOfGas)
        );
        assert_eq!(low.gas_left.as_u64(), 19_999);
        let mut request = invocation(input, 20_000);
        request.id.sequence = 1;
        assert_hard(invoke_native(&mut journal, &mut port, &request).unwrap_err());
        request.id.sequence = 2;
        assert!(
            matches!(invoke_native(&mut journal, &mut port, &request), Err(NativeAdapterError::Port(NativePortError::Domain(message))) if message.contains("Aborted"))
        );
    }
}

fn parent_code(child_gas: u16) -> Vec<u8> {
    // Copy calldata, invoke slashing, then change a slot and emit a log.
    let mut code = vec![
        0x36, 0x60, 0, 0x60, 0, 0x37, 0x60, 0, 0x60, 0, 0x36, 0x60, 0, 0x60, 0, 0x73,
    ];
    code.extend_from_slice(&SLASH);
    code.push(0x61);
    code.extend_from_slice(&child_gas.to_be_bytes());
    code.extend_from_slice(&[
        0xf1, 0x50, 0x60, 9, 0x60, 1, 0x55, 0x60, 0, 0x60, 0, 0xa0, 0,
    ]);
    code
}

fn signed_proof() -> Vec<u8> {
    let key = k256::ecdsa::SigningKey::from_slice(&[0x52; 32]).unwrap();
    let sortition = sortition();
    let signed_vote = |block: u8| {
        let mut unsigned = RlpStream::new_list(2);
        unsigned.append(&vec![block; 32]).append(&sortition);
        let (signature, recovery) = key.sign_prehash(&keccak256(unsigned.out()).0).unwrap();
        let mut signature = signature.to_bytes().to_vec();
        signature.push(recovery.to_byte());
        let mut signed = RlpStream::new_list(3);
        signed
            .append(&vec![block; 32])
            .append(&sortition)
            .append(&signature);
        signed.out().to_vec()
    };
    abi(&signed_vote(1), &signed_vote(2))
}

fn period_state() -> Reader {
    let mut state = Reader::funded();
    let code = vec![0x60, 9, 0x60, 1, 0x55, 0x60, 0, 0x60, 0, 0xa0, 0];
    state.add_code(PREFIX, code.clone());
    state.add_code(SUFFIX, code);
    state
}
#[test]
fn memory_prefix_is_discarded_and_fresh_attempt_succeeds() {
    let owner = Owner::new();
    let state = period_state();
    let before = state.accounts.clone();
    let mut journal = ExecutionJournal::new_with_correction_stage(state.clone(), STAGE);
    let mut port = mixed_native::MixedNativeExecutionPort::new(
        owner
            .chain
            .begin_native_session(1.into(), 0.into())
            .unwrap(),
    );
    let mut sequence = PeriodConsensusSequence::new(1.into());
    let prefix = completed(
        run(
            &mut journal,
            &mut port,
            &mut sequence,
            &tx(PREFIX, 1, vec![]),
        )
        .unwrap(),
    );
    assert_eq!(prefix.status, CodeExecutionStatus::Success);
    assert_eq!(prefix.logs.len(), 1);
    let receipt = journal.settle_transaction().unwrap();
    assert_eq!(receipt.logs.len(), 1);
    assert!(!receipt.writes.accounts.is_empty());
    assert_eq!(receipt.writes.ordinary_storage.len(), 1);
    let error = run(
        &mut journal,
        &mut port,
        &mut sequence,
        &tx(SLASH, 2, malformed_inputs()[0].clone()),
    )
    .unwrap_err();
    let ExecutionDriverError::Native(error) = error else {
        panic!("expected native hard error")
    };
    assert_hard(error);
    assert_eq!(sequence.next_sequence(), 1);
    assert_eq!(
        journal
            .ordinary_storage(
                SUFFIX,
                ConcreteStorageKey({
                    let mut k = [0; 32];
                    k[31] = 1;
                    k
                })
            )
            .unwrap()
            .1,
        BigUint::default()
    );
    drop((receipt, journal, port, sequence));
    assert_eq!(state.accounts, before);
    let mut journal = ExecutionJournal::new_with_correction_stage(state, STAGE);
    let mut port = mixed_native::MixedNativeExecutionPort::new(
        owner
            .chain
            .begin_native_session(1.into(), 0.into())
            .unwrap(),
    );
    let mut sequence = PeriodConsensusSequence::new(1.into());
    for (nonce, address) in [(1, PREFIX), (2, SUFFIX)] {
        let result = completed(
            run(
                &mut journal,
                &mut port,
                &mut sequence,
                &tx(address, nonce, vec![]),
            )
            .unwrap(),
        );
        assert_eq!(result.status, CodeExecutionStatus::Success);
        assert_eq!(result.logs.len(), 1);
        journal.settle_transaction().unwrap();
    }
    assert_eq!(sequence.next_sequence(), 0);
}

#[test]
fn actual_driver_nonce_and_full_gas_cap_checks_precede_nested_decode() {
    let owner = Owner::new();
    for nested in [false, true] {
        for stale in [false, true] {
            let mut state = Reader::funded();
            if nested {
                state.add_code(PARENT, parent_code(20_000));
            }
            if !stale {
                state.accounts.get_mut(&SENDER).unwrap().balance =
                    ConcreteAccountBalance::new(149_999_u64.into());
            }
            let mut journal = ExecutionJournal::new_with_correction_stage(state, STAGE);
            let mut port = mixed_native::MixedNativeExecutionPort::new(
                owner
                    .chain
                    .begin_native_session(1.into(), 0.into())
                    .unwrap(),
            );
            let mut sequence = PeriodConsensusSequence::new(1.into());
            let mut transaction = tx(
                if nested { PARENT } else { SLASH },
                1,
                malformed_inputs()[0].clone(),
            );
            if stale {
                transaction.nonce = FinalChainNonce::zero();
            }
            let result = run(&mut journal, &mut port, &mut sequence, &transaction).unwrap();
            let TransactionExecutionResult::ConsensusFailure(result) = result else {
                panic!("admission must fail")
            };
            assert_eq!(
                result.error,
                if stale {
                    ConsensusFailure::NonceTooLow
                } else {
                    ConsensusFailure::InsufficientBalanceForGas
                }
            );
            assert_eq!(
                result.gas_used.as_u64(),
                if stale { 150_000 } else { 149_999 }
            );
            assert!(result.output.is_empty());
            assert_eq!(sequence.next_sequence(), 0);
            let receipt = journal.settle_transaction().unwrap();
            assert!(receipt.native_invocations.is_empty());
            assert!(receipt.logs.is_empty());
            assert!(receipt.writes.raw_storage.is_empty());
        }
    }
}

#[path = "slashing_hard_error/nested_calls.rs"]
mod nested_calls;
fn slot_one() -> ConcreteStorageKey {
    let mut key = [0; 32];
    key[31] = 1;
    ConcreteStorageKey(key)
}
#[path = "slashing_hard_error/concrete_abort.rs"]
mod concrete_abort;

#[path = "slashing_hard_error/stage_binding.rs"]
mod stage_binding;
