//! Scores top-level user transactions at durable publication.

use anyhow::Result;
use rustaxa_evm::contracts::{
    CodeExecutionError, CodeExecutionStatus, ConsensusFailure, ExecutionTransaction,
    ExecutionTransactionKind, TransactionExecutionResult,
};
use rustaxa_storage::Storage;
use rustaxa_types::validator_signals::execution::{
    FINALIZED_OUTCOMES, Outcome, record_scored_period,
};
use rustaxa_types::validator_signals::{Event, capture_enabled, metrics_enabled, record};

const SAMPLES_PER_PERIOD: usize = 64;

#[derive(Default)]
pub(super) struct FinalizedOutcomes {
    counts: [u64; Outcome::COUNT],
    samples: Vec<Sample>,
    capture: bool,
}

struct Sample {
    hash: [u8; 32],
    position: u32,
    outcome: Outcome,
}

impl FinalizedOutcomes {
    pub(super) fn start() -> Option<Self> {
        let capture = capture_enabled();
        (metrics_enabled() || capture).then(|| Self {
            capture,
            ..Default::default()
        })
    }

    pub(super) fn observe(
        &mut self,
        transaction: &ExecutionTransaction,
        result: &TransactionExecutionResult,
    ) {
        if transaction.kind == ExecutionTransactionKind::System {
            return;
        }
        let outcome = classify(result);
        self.counts[outcome as usize] += 1;
        if self.capture && transaction.hash[0] < 16 && self.samples.len() < SAMPLES_PER_PERIOD {
            self.samples.push(Sample {
                hash: transaction.hash,
                position: transaction.position.as_u32(),
                outcome,
            });
        }
    }

    pub(super) fn publish(self, period: u64, durable: bool) {
        if durable {
            self.record(period, "execution");
        }
    }

    fn record(self, period: u64, source: &'static str) {
        for (index, count) in self.counts.iter().copied().enumerate() {
            if count != 0 {
                FINALIZED_OUTCOMES.add(index, count);
            }
        }
        record_scored_period(period);
        record(|| {
            let users = self.counts.iter().sum::<u64>();
            let successes = self.counts[Outcome::Success as usize];
            Event::new("execution", "finalized_user_outcomes")
                .number("period", period)
                .number("users", users)
                .number("successes", successes)
                .number("failures", users - successes)
                .number("unknown", self.counts[Outcome::Unknown as usize])
                .number("sampled_users", self.samples.len() as u64)
                .label("source", source)
        });
        for sample in self.samples {
            record(|| {
                Event::new("execution", "finalized_user_outcome")
                    .sampled()
                    .number("period", period)
                    .number("position", u64::from(sample.position))
                    .digest("transaction", sample.hash)
                    .label("outcome", sample.outcome.name())
            });
        }
    }
}

fn classify(result: &TransactionExecutionResult) -> Outcome {
    match result {
        TransactionExecutionResult::Executed(execution) => match &execution.status {
            CodeExecutionStatus::Success => Outcome::Success,
            CodeExecutionStatus::Failure(error) => match error {
                CodeExecutionError::Revert => Outcome::Revert,
                CodeExecutionError::OutOfGas => Outcome::OutOfGas,
                CodeExecutionError::InvalidOpcode(_) => Outcome::InvalidOpcode,
                CodeExecutionError::StackUnderflow => Outcome::StackUnderflow,
                CodeExecutionError::StackOverflow => Outcome::StackOverflow,
                CodeExecutionError::StaticViolation => Outcome::StaticViolation,
                CodeExecutionError::Depth => Outcome::Depth,
                CodeExecutionError::CreateCollision => Outcome::CreateCollision,
                CodeExecutionError::ContractSize => Outcome::ContractSize,
                CodeExecutionError::CodeDepositOutOfGas => Outcome::CodeDepositOutOfGas,
                CodeExecutionError::InvalidJump => Outcome::InvalidJump,
                CodeExecutionError::ReturnDataOutOfBounds => Outcome::ReturnDataOutOfBounds,
                CodeExecutionError::GasUintOverflow => Outcome::GasUintOverflow,
                CodeExecutionError::Native(_) => Outcome::NativeFailure,
            },
        },
        TransactionExecutionResult::ConsensusFailure(failure) => match failure.error {
            ConsensusFailure::InsufficientBalanceForGas => Outcome::InsufficientBalanceForGas,
            ConsensusFailure::NonceTooLow => Outcome::NonceTooLow,
            ConsensusFailure::IntrinsicGasOverflow => Outcome::IntrinsicGasOverflow,
            ConsensusFailure::IntrinsicGas => Outcome::IntrinsicGas,
            ConsensusFailure::InsufficientBalanceForTransfer => {
                Outcome::InsufficientBalanceForTransfer
            }
        },
    }
}

pub(crate) fn record_recovered_outcomes(storage: &Storage, period: u64) -> Result<()> {
    let Some(mut outcomes) = FinalizedOutcomes::start() else {
        return Ok(());
    };
    let users = usize::try_from(storage.transaction().count(period)?)?;
    let receipts = storage.period().receipt(period)?;
    // Canonical receipt order starts with regular transactions. Recovery has their
    // receipt status, while typed engine failure reasons were only held in memory.
    let successes = rlp::Rlp::new(&receipts)
        .iter()
        .take(users)
        .filter(|receipt| receipt.val_at::<u8>(0) == Ok(1))
        .count();
    outcomes.counts[Outcome::Success as usize] = successes as u64;
    outcomes.counts[Outcome::Unknown as usize] = (users - successes) as u64;
    outcomes.record(period, "recovery");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustaxa_evm::contracts::ExecutedTransactionResult;

    #[test]
    fn scores_user_success_and_typed_revert_and_excludes_system() {
        let mut outcomes = FinalizedOutcomes::default();
        let mut transaction = ExecutionTransaction {
            position: 0.into(),
            hash: [0x01; 32],
            sender: [0x01; 20],
            receiver: Some([0x02; 20]),
            nonce: 0.into(),
            gas_price: Default::default(),
            gas_limit: 21_000.into(),
            value: Default::default(),
            input: Vec::new(),
            canonical_rlp: None,
            kind: ExecutionTransactionKind::Call,
        };
        let mut result = ExecutedTransactionResult {
            status: CodeExecutionStatus::Success,
            gas_used: 21_000.into(),
            refund_applied: 0.into(),
            output: Vec::new(),
            attempted_contract_address: None,
            logs: Vec::new(),
        };
        outcomes.observe(
            &transaction,
            &TransactionExecutionResult::Executed(result.clone()),
        );
        result.status = CodeExecutionStatus::Failure(CodeExecutionError::Revert);
        transaction.kind = ExecutionTransactionKind::Create;
        outcomes.observe(
            &transaction,
            &TransactionExecutionResult::Executed(result.clone()),
        );
        transaction.kind = ExecutionTransactionKind::System;
        outcomes.observe(&transaction, &TransactionExecutionResult::Executed(result));

        assert_eq!(outcomes.counts[Outcome::Success as usize], 1);
        assert_eq!(outcomes.counts[Outcome::Revert as usize], 1);
        assert_eq!(outcomes.counts.iter().sum::<u64>(), 2);
        assert!(outcomes.samples.is_empty());
    }
}
