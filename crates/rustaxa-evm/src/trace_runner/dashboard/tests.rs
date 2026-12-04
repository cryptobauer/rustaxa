use super::*;
use crate::contracts::{ExecutionGasPrice, ExecutionTransactionKind, ExecutionValue};
use crate::profile::InstructionPhase;
use crate::trace::TraceFrameEnter;
use rustaxa_types::{
    FinalChainBlockNumber,
    concrete_state::{
        ConcreteAccountRecord, ConcreteRead, ConcreteStateIdentity, ConcreteStorageKey,
    },
};

struct EmptyParent;

impl ConcreteStateRead for EmptyParent {
    fn identity(&self) -> ConcreteStateIdentity {
        ConcreteStateIdentity {
            period: 0_u64.into(),
            state_root: [0; 32],
        }
    }

    fn account(
        &self,
        _address: [u8; 20],
    ) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError> {
        Ok(ConcreteRead::Absent)
    }

    fn storage(
        &self,
        _address: [u8; 20],
        _key: ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        Ok(ConcreteRead::Absent)
    }

    fn code(&self, _hash: [u8; 32]) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        Ok(ConcreteRead::Absent)
    }
}

impl BlockHashRead for EmptyParent {
    fn block_hash(&self, number: FinalChainBlockNumber) -> Result<[u8; 32], BlockHashReadError> {
        Err(BlockHashReadError::HistoryUnavailable(number))
    }
}

impl NativeAddressClassifier for EmptyParent {
    fn is_native_address(&self, _period: FinalChainBlockNumber, _address: [u8; 20]) -> bool {
        false
    }
}

fn block() -> ExecutionBlockContext {
    ExecutionBlockContext {
        period: 1_u64.into(),
        author: [0; 20],
        timestamp: 0,
        gas_limit: 1_000_000_u64.into(),
        chain_id: 0,
        difficulty: BigUint::default(),
    }
}

fn deployment(input: Vec<u8>) -> ExecutionTransaction {
    ExecutionTransaction {
        position: 0_u32.into(),
        hash: [0; 32],
        sender: [0; 20],
        receiver: None,
        nonce: Default::default(),
        gas_price: ExecutionGasPrice::new(BigUint::default()),
        gas_limit: 1_000_000_u64.into(),
        value: ExecutionValue::new(BigUint::default()),
        input,
        canonical_rlp: None,
        kind: ExecutionTransactionKind::Create,
    }
}

#[test]
fn dashboard_cancels_inside_an_opcode_loop() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let steps = AtomicUsize::new(0);
    let keep_running = || steps.fetch_add(1, Ordering::Relaxed) < 100;
    let parent = EmptyParent;
    let (status, data) = run_dashboard_replay(
        &parent,
        &parent,
        &parent,
        &DashboardReplay {
            block: &block(),
            transactions: &[deployment(vec![0x5b, 0x60, 0x00, 0x56])],
            receipts: &[(true, 0)],
            envelope_rules: EnvelopeRules { cornus: false },
            profile: ExecutionProfile::for_phase(InstructionPhase::Californicum),
            credit_fees: false,
            kind: ReplayKind::Trace,
            keep_running: &keep_running,
        },
    )
    .unwrap();

    assert_eq!(status, ReplayStatus::Cancelled);
    assert_eq!(data, Value::Null);
    assert!(steps.load(Ordering::Relaxed) <= 103);
}

#[test]
fn dashboard_accounts_for_unfunded_nested_creation() {
    let parent = EmptyParent;
    let reader = BorrowedCommitted(&parent);
    let state = DashboardState::new(&reader);
    let profile = ExecutionProfile::for_phase(InstructionPhase::Californicum);
    let mut journal = state.journal(profile.correction_stage());
    let mut frames = DashboardFrames::new(&|| true);
    frames.capture = true;

    // CREATE with value 1 fails because the enclosing creation has zero balance.
    let execution = execute_traced(
        &mut journal,
        &parent,
        &parent,
        &block(),
        &deployment(vec![0x60, 0, 0x60, 0, 0x60, 1, 0xf0, 0x00]),
        EnvelopeRules { cornus: false },
        profile,
        &mut frames,
    )
    .unwrap();

    assert!(
        matches!(execution, TransactionExecutionResult::Executed(result)
        if result.status == CodeExecutionStatus::Success)
    );
    let (status, data) = frames.finish().unwrap();
    assert_eq!(status, ReplayStatus::Truncated);
    assert_eq!(data["omitted"], 1);
    assert_eq!(data["frames"].as_array().unwrap().len(), 1);
    assert_eq!(data["frames"][0]["success"], true);
}

#[test]
fn dashboard_accounts_for_target_rejection_before_any_frame() {
    let (status, data) = DashboardFrames::new(&|| true).finish().unwrap();
    assert_eq!(status, ReplayStatus::Truncated);
    assert_eq!(data["omitted"], 1);
    assert!(data["frames"].as_array().unwrap().is_empty());
}

fn enter(depth: u16) -> TraceEvent {
    TraceEvent::FrameEnter(TraceFrameEnter {
        depth,
        kind: TraceFrameKind::DelegateCall,
        caller: [0x11; 20],
        state_address: [0x22; 20],
        code_address: Some([0x33; 20]),
        gas: 100,
        value: vec![2],
        input: Vec::new(),
        code: Vec::new(),
        precompile: false,
    })
}

fn exit(depth: u16, error: Option<CodeExecutionError>) -> TraceFrameExit {
    TraceFrameExit {
        depth,
        supplied_gas: 100,
        remaining_gas: 90,
        error,
        output: Vec::new(),
    }
}

#[test]
fn dashboard_frames_keep_preorder_and_bound_revert_data() {
    let mut frames = DashboardFrames::new(&|| true);
    frames.observe(enter(1));
    for _ in 0..MAX_FRAMES {
        frames.observe(enter(2));
        frames.observe_frame_exit(
            exit(2, Some(CodeExecutionError::Revert)),
            &[0xff; MAX_REVERT_BYTES_PER_FRAME + 1],
        );
    }
    frames.observe_frame_exit(exit(1, None), &[]);

    let (status, data) = frames.finish().unwrap();
    assert_eq!(status, ReplayStatus::Truncated);
    assert_eq!(data["omitted"], 1);
    let rows = data["frames"].as_array().unwrap();
    assert_eq!(rows.len(), MAX_FRAMES);
    assert_eq!(rows[0]["depth"], 0);
    assert_eq!(rows[0]["success"], true);
    assert_eq!(rows[0]["gas_used"], "10");
    assert_eq!(rows[1]["depth"], 1);
    assert_eq!(rows[1]["target"], hex_data(&[0x33; 20]));
    assert_eq!(rows[1]["context"], hex_data(&[0x22; 20]));
    assert_eq!(rows[1]["success"], false);
    assert_eq!(rows[1]["revert_data_omitted"], 1);
    assert_eq!(rows[1]["revert_data"].as_str().unwrap().len(), 514);
    assert_eq!(rows[MAX_FRAMES - 1]["revert_data"], "0x");
    assert!(serde_json::to_vec(&data).unwrap().len() < 256 * 1024);
}

#[test]
fn dashboard_only_decodes_complete_canonical_abi_reverts() {
    let mut output = vec![0; 100];
    output[..4].copy_from_slice(&[0x08, 0xc3, 0x79, 0xa0]);
    output[35] = 32;
    output[67] = 4;
    output[68..72].copy_from_slice(b"halt");
    assert_eq!(revert_reason(&output).as_deref(), Some("halt"));
    assert!(revert_reason(&output[..99]).is_none());
    output[99] = 1;
    assert!(revert_reason(&output).is_none());
}
