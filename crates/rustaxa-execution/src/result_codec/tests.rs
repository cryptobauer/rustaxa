use super::*;
use rustaxa_evm::contracts::{
    ConsensusFailureResult, ExecutedTransactionResult, ExecutionTransactionKind,
};

fn transaction(position: u32, hash: u8, kind: ExecutionTransactionKind) -> ExecutionTransaction {
    ExecutionTransaction {
        position: position.into(),
        hash: [hash; 32],
        sender: [0; 20],
        receiver: (kind != ExecutionTransactionKind::Create).then_some([1; 20]),
        nonce: Default::default(),
        gas_price: Default::default(),
        gas_limit: 30_000.into(),
        value: Default::default(),
        input: Vec::new(),
        canonical_rlp: None,
        kind,
    }
}

#[test]
fn proposal_results_match_version_one_digest() {
    let request = [0x44; 32];
    assert_eq!(
        hex::encode(result_digest(request, std::iter::empty())),
        "ffe0d2bf3b3d875adb1dc72917f6b99af52e12ba47d4b5f0a9d4e13253b5fd25"
    );

    let transactions = [
        transaction(0, 0x11, ExecutionTransactionKind::Call),
        transaction(1, 0x22, ExecutionTransactionKind::Create),
        transaction(2, 0x33, ExecutionTransactionKind::System),
    ];
    let outcomes = [
        TransactionExecutionResult::Executed(ExecutedTransactionResult {
            status: CodeExecutionStatus::Success,
            gas_used: 21_000.into(),
            refund_applied: 0.into(),
            output: vec![0xab],
            attempted_contract_address: None,
            logs: vec![ExecutionLog {
                address: [0xa4; 20],
                topics: vec![[0xa5; 32]],
                data: vec![0xc1],
            }],
        }),
        TransactionExecutionResult::ConsensusFailure(ConsensusFailureResult {
            error: ConsensusFailure::IntrinsicGas,
            gas_used: 3.into(),
            attempted_contract_address: Some([0xa2; 20]),
            output: Vec::new(),
        }),
        TransactionExecutionResult::Executed(ExecutedTransactionResult {
            status: CodeExecutionStatus::Failure(CodeExecutionError::Revert),
            gas_used: 21_002.into(),
            refund_applied: 0.into(),
            output: vec![1, 2],
            attempted_contract_address: None,
            logs: Vec::new(),
        }),
    ];
    let results = transactions
        .iter()
        .zip(&outcomes)
        .zip([0xa1, 0xa2, 0xa3])
        .map(|((transaction, result), root)| {
            let state = ConcreteStateIdentity {
                period: 12.into(),
                state_root: [root; 32],
            };
            (transaction, result, state)
        });
    assert_eq!(
        hex::encode(result_digest(request, results)),
        "45b480f80689647fe1d037e8dfd4f7162b1c4e3eeb9c60836dbe258da25aa5da"
    );
}
