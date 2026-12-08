//! Bounded execution outcomes for durably published user transactions.

use super::{Counter, Export, Gauge};

macro_rules! outcome_labels {
    ($($variant:ident => $label:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum Outcome {
            $($variant),+
        }

        impl Outcome {
            const LABELS: &'static [[&'static str; 1]] = &[$([$label]),+];
            pub const COUNT: usize = Self::LABELS.len();

            pub const fn name(self) -> &'static str {
                Self::LABELS[self as usize][0]
            }
        }

        pub static FINALIZED_OUTCOMES: Counter<{ Outcome::COUNT }> = Counter::new(
            "rustaxa_finalized_user_transaction_outcomes_total",
            "Execution outcomes of newly durable user transactions",
            ["outcome"],
            [$([$label]),+],
        );
    };
}

outcome_labels! {
    Success => "success",
    Revert => "revert",
    OutOfGas => "out_of_gas",
    InvalidOpcode => "invalid_opcode",
    StackUnderflow => "stack_underflow",
    StackOverflow => "stack_overflow",
    StaticViolation => "static_violation",
    Depth => "depth",
    CreateCollision => "create_collision",
    ContractSize => "contract_size",
    CodeDepositOutOfGas => "code_deposit_out_of_gas",
    InvalidJump => "invalid_jump",
    ReturnDataOutOfBounds => "return_data_out_of_bounds",
    GasUintOverflow => "gas_uint_overflow",
    NativeFailure => "native_failure",
    InsufficientBalanceForGas => "insufficient_balance_for_gas",
    NonceTooLow => "nonce_too_low",
    IntrinsicGasOverflow => "intrinsic_gas_overflow",
    IntrinsicGas => "intrinsic_gas",
    InsufficientBalanceForTransfer => "insufficient_balance_for_transfer",
    Unknown => "unknown",
}

pub static FINALIZED_OUTCOMES_PERIOD: Gauge<1, 0> = Gauge::new(
    "rustaxa_finalized_user_transaction_outcomes_period",
    "Latest newly durable period scored by the execution outcome collector",
    [],
    [[]],
);

pub fn record_scored_period(period: u64) {
    FINALIZED_OUTCOMES_PERIOD.adjust(0, |current| current.max(period.min(u64::MAX - 1)));
}

pub static FAMILIES: &[&dyn Export] = &[&FINALIZED_OUTCOMES, &FINALIZED_OUTCOMES_PERIOD];
