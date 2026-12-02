//! Taraxa transaction envelope admission and gas settlement.
//!
//! The envelope keeps fee, value and nonce arithmetic at the pinned Go widths
//! and leaves bytecode/native execution to the frame driver. Consensus failures
//! retain their distinct charging path and never masquerade as code failures.

use num_bigint::{BigUint, Sign};
use rustaxa_types::FinalChainGas;

use crate::{
    contracts::{
        CodeExecutionError, CodeExecutionStatus, ConsensusFailure, ConsensusFailureResult,
        ExecutedTransactionResult, ExecutionTransaction, TransactionExecutionResult,
    },
    journal::{ExecutionJournal, JournalError},
};
use rustaxa_types::concrete_state::execution::ConcreteExecutionRead;

/// Historical envelope switches selected from the finalized period.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EnvelopeRules {
    /// Cornus advances the supplied nonce on affordability/intrinsic failures.
    pub cornus: bool,
}

/// Gas constants used by the reference intrinsic-gas calculation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IntrinsicGasSchedule {
    /// Base cost for an ordinary call transaction.
    pub transaction: FinalChainGas,
    /// Base cost for top-level contract creation.
    pub creation: FinalChainGas,
    /// Cost for one zero calldata/initcode byte.
    pub zero_byte: FinalChainGas,
    /// Cost for one nonzero calldata/initcode byte.
    pub nonzero_byte: FinalChainGas,
}

impl IntrinsicGasSchedule {
    /// Pre-Istanbul Taraxa schedule used by the pinned envelope corpus.
    pub const PINNED: Self = Self {
        transaction: FinalChainGas::new(21_000),
        creation: FinalChainGas::new(53_000),
        zero_byte: FinalChainGas::new(4),
        nonzero_byte: FinalChainGas::new(68),
    };

    /// Computes intrinsic gas with checked `u64` arithmetic.
    pub fn calculate(
        self,
        input: &[u8],
        contract_creation: bool,
    ) -> Result<FinalChainGas, ConsensusFailure> {
        let base = if contract_creation {
            self.creation.as_u64()
        } else {
            self.transaction.as_u64()
        };
        rustaxa_types::transaction::intrinsic_gas_with_costs(
            input,
            base,
            self.zero_byte.as_u64(),
            self.nonzero_byte.as_u64(),
        )
        .map(FinalChainGas::new)
        .map_err(|_| ConsensusFailure::IntrinsicGasOverflow)
    }
}

/// Admitted transaction facts passed to the top-level frame driver.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdmittedTransaction {
    /// Gas remaining after intrinsic gas.
    pub action_gas: FinalChainGas,
    /// Full gas cap used by settlement and consensus-failure charging.
    pub gas_limit: FinalChainGas,
}

/// Admission either yields action gas or a terminal consensus result.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EnvelopeAdmission {
    /// Envelope checks passed and top-level execution may begin.
    Admitted(AdmittedTransaction),
    /// Envelope stopped before a normal code result was accepted.
    Rejected(ConsensusFailureResult),
}

/// Terminal top-level frame facts consumed by envelope settlement.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FrameSettlement {
    /// Frame completion category.
    pub status: FrameSettlementStatus,
    /// Action gas left after frame execution.
    pub gas_left: FinalChainGas,
    /// Return/revert bytes retained by the reference.
    pub output: Vec<u8>,
    /// Address attempted by top-level CREATE, including failure.
    pub attempted_contract_address: Option<[u8; 20]>,
}

/// Top-level completion category before envelope gas settlement.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FrameSettlementStatus {
    /// Code/native execution succeeded.
    Success,
    /// Code/native execution failed after admission.
    CodeFailure(CodeExecutionError),
    /// The top-level value transfer failed; this remains a consensus outcome.
    InsufficientBalanceForTransfer,
}

/// Infrastructure failure while mutating authoritative journal state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EnvelopeError {
    /// Journal read/mutation failed; the pending period must abort.
    Journal(JournalError),
    /// Frame gas exceeded the action gas admitted by the envelope.
    GasInvariant,
}

impl std::fmt::Display for EnvelopeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "transaction envelope: {self:?}")
    }
}

impl std::error::Error for EnvelopeError {}

impl From<JournalError> for EnvelopeError {
    fn from(error: JournalError) -> Self {
        Self::Journal(error)
    }
}

/// Applies up-front fee and nonce admission in reference order.
pub fn admit<R: ConcreteExecutionRead>(
    journal: &mut ExecutionJournal<R>,
    transaction: &ExecutionTransaction,
    rules: EnvelopeRules,
    schedule: IntrinsicGasSchedule,
) -> Result<EnvelopeAdmission, EnvelopeError> {
    let sender = transaction.sender;
    let account = journal.account(sender)?;
    let sender_nonce = account.nonce;
    let gas_cap = transaction.gas_limit.as_u64();
    let price = transaction.gas_price.value();
    let gas_fee = price * gas_cap;
    let balance = account.balance.value();
    if sender != [0_u8; 20] && (balance.sign() == Sign::Minus || balance.magnitude() < &gas_fee) {
        let available = if balance.sign() == Sign::Minus {
            BigUint::default()
        } else {
            // A nonnegative balance below the fee implies a positive price.
            balance.magnitude() / price
        };
        let charged = &available * price;
        journal.subtract_balance(sender, &charged)?;
        if rules.cornus && transaction.nonce >= sender_nonce {
            journal.set_nonce(sender, transaction.nonce.next())?;
        }
        crate::journal::duration_journal_admission_terminal(sender, 1);
        return Ok(EnvelopeAdmission::Rejected(consensus_result(
            ConsensusFailure::InsufficientBalanceForGas,
            FinalChainGas::new(
                available
                    .try_into()
                    .expect("insufficient affordability quotient is below u64 gas cap"),
            ),
        )));
    }

    journal.subtract_balance(sender, &gas_fee)?;

    if transaction.nonce < sender_nonce {
        crate::journal::duration_journal_admission_terminal(sender, 2);
        return Ok(EnvelopeAdmission::Rejected(consensus_result(
            ConsensusFailure::NonceTooLow,
            transaction.gas_limit,
        )));
    }

    let action_gas = schedule
        .calculate(&transaction.input, transaction.receiver.is_none())
        .and_then(|intrinsic| {
            transaction
                .gas_limit
                .checked_sub(intrinsic)
                .ok_or(ConsensusFailure::IntrinsicGas)
        });
    let action_gas = match action_gas {
        Ok(gas) => gas,
        Err(error) => {
            if rules.cornus {
                journal.set_nonce(sender, transaction.nonce.next())?;
            }
            let reason = if error == ConsensusFailure::IntrinsicGasOverflow {
                3
            } else {
                4
            };
            crate::journal::duration_journal_admission_terminal(sender, reason);
            return Ok(EnvelopeAdmission::Rejected(consensus_result(
                error,
                transaction.gas_limit,
            )));
        }
    };

    if transaction.receiver.is_none() {
        // CREATE derives its address from this exact nonce and increments it in
        // the frame driver before collision/child checkpoint handling.
        journal.set_nonce(sender, transaction.nonce.clone())?;
    } else {
        journal.set_nonce(sender, transaction.nonce.next())?;
    }
    Ok(EnvelopeAdmission::Admitted(AdmittedTransaction {
        action_gas,
        gas_limit: transaction.gas_limit,
    }))
}

/// Settles action gas and refunds after an admitted top-level frame.
pub fn settle<R: ConcreteExecutionRead>(
    journal: &mut ExecutionJournal<R>,
    transaction: &ExecutionTransaction,
    admitted: &AdmittedTransaction,
    frame: FrameSettlement,
) -> Result<TransactionExecutionResult, EnvelopeError> {
    if admitted.action_gas > admitted.gas_limit
        || admitted.gas_limit != transaction.gas_limit
        || frame.gas_left > admitted.action_gas
    {
        return Err(EnvelopeError::GasInvariant);
    }
    let status = match frame.status {
        FrameSettlementStatus::Success => CodeExecutionStatus::Success,
        FrameSettlementStatus::CodeFailure(error) => CodeExecutionStatus::Failure(error),
        FrameSettlementStatus::InsufficientBalanceForTransfer => {
            return Ok(TransactionExecutionResult::ConsensusFailure(
                ConsensusFailureResult {
                    error: ConsensusFailure::InsufficientBalanceForTransfer,
                    gas_used: admitted.gas_limit,
                    attempted_contract_address: frame.attempted_contract_address,
                    output: frame.output,
                },
            ));
        }
    };
    let spent_before_refund = admitted
        .gas_limit
        .checked_sub(frame.gas_left)
        .ok_or(EnvelopeError::GasInvariant)?;
    let refund_cap = spent_before_refund.as_u64() / 2;
    let refund = journal.refund().min(refund_cap);
    let gas_left = frame
        .gas_left
        .checked_add(FinalChainGas::new(refund))
        .expect("refund is capped by spent gas");
    let gas_used = admitted
        .gas_limit
        .checked_sub(gas_left)
        .expect("settled gas left cannot exceed gas cap");
    let refunded_fee = transaction.gas_price.value() * gas_left.as_u64();
    journal.add_balance(transaction.sender, &refunded_fee)?;

    Ok(TransactionExecutionResult::Executed(
        ExecutedTransactionResult {
            status,
            gas_used,
            refund_applied: FinalChainGas::new(refund),
            output: frame.output,
            attempted_contract_address: frame.attempted_contract_address,
            logs: journal.logs().to_vec(),
        },
    ))
}

fn consensus_result(error: ConsensusFailure, gas_used: FinalChainGas) -> ConsensusFailureResult {
    ConsensusFailureResult {
        error,
        gas_used,
        attempted_contract_address: None,
        output: Vec::new(),
    }
}
