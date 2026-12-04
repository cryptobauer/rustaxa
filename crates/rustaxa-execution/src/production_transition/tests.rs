//! Byte vectors from the signed parent revert in the StateAPI mixed workload.

use super::*;
use rustaxa_evm::input::decode_legacy_input;

#[test]
fn parent_revert_matches_go_projection_and_receipt_bytes() {
    let signed = hex::decode(concat!(
        "f86207018307a12094f660e5ab1cf0ec7fb0b4cc1eace444a78f7d70f480808206b6",
        "a056d7eeebc16a1abf20808f4a6611d039bb487f88055007396c1b6caf77d78081",
        "a03fc5960f767e15ca4aa997143789a17fd9c9600f7d2ecd278f1a7f22932f75fc",
    ))
    .unwrap();
    let transaction = decode_legacy_input(7.into(), &signed, LegacyInputKind::Signed).unwrap();
    let transaction_rlp = projection_transaction(&transaction).unwrap();
    assert_eq!(
        hex::encode(transaction_rlp),
        "f2941a642f0e3c3af545e7acbd38b07251b3990914f10194f660e5ab1cf0ec7fb0b4cc1eace444a78f7d70f407808307a12080"
    );
    let output = TransactionExecutionResult::Executed(ExecutedTransactionResult {
        status: CodeExecutionStatus::Failure(CodeExecutionError::Revert),
        gas_used: 51_732.into(),
        refund_applied: 0.into(),
        output: Vec::new(),
        attempted_contract_address: None,
        logs: Vec::new(),
    });
    let result = prepared::publication_result(&transaction, &output, 436_176);
    assert_eq!(hex::encode(&result.receipt_rlp), "ca8082ca148306a7d0c080");
    assert_eq!(
        hex::encode(encode_concrete_execution_result(&result)),
        "ee80940000000000000000000000000000000000000000c082ca1492657865637574696f6e20726576657274656480"
    );
}

#[cfg(feature = "production_integration_test")]
mod dpos_oracle;
mod retained_mainnet;

#[cfg(feature = "production_integration_test")]
mod dpos_replay;
