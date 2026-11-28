//! Encodes transaction results for the period result digest.

use rlp::RlpStream;
use rustaxa_evm::contracts::{
    CodeExecutionError, CodeExecutionStatus, ConsensusFailure, ExecutionLog, ExecutionTransaction,
    TransactionExecutionResult,
};
use rustaxa_types::concrete_state::ConcreteStateIdentity;
use tiny_keccak::{Hasher, Keccak};

/// Returns the Keccak-256 digest of the encoded bytes.
pub(super) fn hash(bytes: &[u8]) -> [u8; 32] {
    let mut result = [0; 32];
    let mut h = Keccak::v256();
    h.update(bytes);
    h.finalize(&mut result);
    result
}
/// Returns the gas used for an executed transaction or a consensus failure.
pub(crate) fn gas_used(result: &TransactionExecutionResult) -> u64 {
    match result {
        TransactionExecutionResult::Executed(r) => r.gas_used.as_u64(),
        TransactionExecutionResult::ConsensusFailure(r) => r.gas_used.as_u64(),
    }
}
/// Hashes the version-1 result table for an exact proposal request.
pub(super) fn result_digest<'a>(
    request_digest: [u8; 32],
    results: impl ExactSizeIterator<
        Item = (
            &'a ExecutionTransaction,
            &'a TransactionExecutionResult,
            ConcreteStateIdentity,
        ),
    >,
) -> [u8; 32] {
    let mut encoded = RlpStream::new_list(4);
    encoded
        .append(&b"rustaxa-pbft-probe-results".as_slice())
        .append(&1_u8)
        .append(&request_digest.as_slice())
        .begin_list(results.len());
    for (transaction, result, state) in results {
        append_result(&mut encoded, transaction, result, state);
    }
    hash(&encoded.out())
}

#[cfg(test)]
mod tests;

fn append_result(
    out: &mut RlpStream,
    transaction: &ExecutionTransaction,
    result: &TransactionExecutionResult,
    identity: ConcreteStateIdentity,
) {
    out.begin_list(9)
        .append(&transaction.hash.as_slice())
        .append(&gas_used(result))
        .append(&identity.state_root.as_slice());
    let (category, status, detail, output, refund, created, logs) = match result {
        TransactionExecutionResult::Executed(r) => {
            let (status, detail) = match &r.status {
                CodeExecutionStatus::Success => (0_u8, vec![]),
                CodeExecutionStatus::Failure(error) => code_status(error),
            };
            (
                0_u8,
                status,
                detail,
                &r.output,
                r.refund_applied.as_u64(),
                r.attempted_contract_address,
                r.logs.as_slice(),
            )
        }
        TransactionExecutionResult::ConsensusFailure(r) => {
            let status = match r.error {
                ConsensusFailure::InsufficientBalanceForGas => 0_u8,
                ConsensusFailure::NonceTooLow => 1,
                ConsensusFailure::IntrinsicGasOverflow => 2,
                ConsensusFailure::IntrinsicGas => 3,
                ConsensusFailure::InsufficientBalanceForTransfer => 4,
            };
            (
                1_u8,
                status,
                vec![],
                &r.output,
                0,
                r.attempted_contract_address,
                &[] as &[ExecutionLog],
            )
        }
    };
    out.begin_list(3)
        .append(&category)
        .append(&status)
        .append(&detail);
    out.append(output).append(&refund);
    out.begin_list(usize::from(created.is_some()));
    if let Some(created) = created {
        out.append(&created.as_slice());
    }
    out.begin_list(logs.len());
    for log in logs {
        out.begin_list(3)
            .append(&log.address.as_slice())
            .begin_list(log.topics.len());
        for topic in &log.topics {
            out.append(&topic.as_slice());
        }
        out.append(&log.data);
    }
    out.append(&transaction.position.as_u32());
}
fn code_status(error: &CodeExecutionError) -> (u8, Vec<u8>) {
    use CodeExecutionError::*;
    match error {
        Revert => (1, vec![]),
        OutOfGas => (2, vec![]),
        InvalidOpcode(opcode) => (3, vec![*opcode]),
        StackUnderflow => (4, vec![]),
        StackOverflow => (5, vec![]),
        StaticViolation => (6, vec![]),
        Depth => (7, vec![]),
        CreateCollision => (8, vec![]),
        ContractSize => (9, vec![]),
        CodeDepositOutOfGas => (10, vec![]),
        InvalidJump => (11, vec![]),
        ReturnDataOutOfBounds => (12, vec![]),
        GasUintOverflow => (13, vec![]),
        Native(error) => (14, error.error.as_bytes().to_vec()),
    }
}
