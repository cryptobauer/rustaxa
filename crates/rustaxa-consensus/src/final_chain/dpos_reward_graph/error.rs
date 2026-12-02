//! Typed reward graph failures and their display text.

use super::*;

#[derive(Clone, Debug, Eq, PartialEq)]
/// Typed failures for graph decoding, arithmetic, and reference updates.
/// Public mutations stage a clone, so any error leaves the receiver unchanged.
pub enum DposRewardGraphError {
    UnsupportedSchema(u8),
    InvalidRlp(String),
    InvalidAddress(&'static str),
    DuplicateNode {
        validator: Validator,
        block: u64,
    },
    DuplicateCursor {
        validator: Validator,
        delegator: Delegator,
    },
    DuplicateHead {
        validator: Validator,
    },
    DuplicateStaleHead {
        validator: Validator,
    },
    DanglingHead {
        validator: Validator,
        block: u64,
    },
    DanglingCursor {
        validator: Validator,
        delegator: Delegator,
        block: u64,
    },
    MissingNode {
        validator: Validator,
        block: u64,
    },
    MissingCursor {
        validator: Validator,
        delegator: Delegator,
    },
    MissingHead {
        validator: Validator,
    },
    GraphHistoryIncomplete,
    CountMismatch {
        validator: Validator,
        block: u64,
    },
    CountOverflow {
        validator: Validator,
        block: u64,
    },
    CountUnderflow {
        validator: Validator,
        block: u64,
    },
    CheckpointRegression {
        current: u64,
        next: u64,
    },
    MissingStaleHead {
        validator: Validator,
    },
    StaleHeadConflict {
        validator: Validator,
    },
    ZeroDenominator,
    ArithmeticUnderflow {
        left: &'static str,
        right: &'static str,
    },
}

impl fmt::Display for DposRewardGraphError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use DposRewardGraphError::*;
        match self {
            UnsupportedSchema(version) => write!(f, "unsupported reward graph schema: {version}"),
            InvalidRlp(message) => write!(f, "invalid reward graph rlp: {message}"),
            InvalidAddress(field) => write!(f, "invalid address for {field}"),
            DuplicateNode { validator, block } => {
                write!(f, "duplicate node ({validator:?}, {block})")
            }
            DuplicateCursor {
                validator,
                delegator,
            } => write!(f, "duplicate cursor ({validator:?}, {delegator:?})"),
            DuplicateHead { validator } => write!(f, "duplicate head for validator {validator:?}"),
            DuplicateStaleHead { validator } => {
                write!(f, "duplicate stale head marker for validator {validator:?}")
            }
            DanglingHead { validator, block } => {
                write!(f, "dangling validator head {validator:?} -> {block}")
            }
            DanglingCursor {
                validator,
                delegator,
                block,
            } => write!(
                f,
                "dangling cursor ({validator:?}, {delegator:?}) -> {block}"
            ),
            MissingNode { validator, block } => {
                write!(f, "missing node ({validator:?}, {block})")
            }
            MissingCursor {
                validator,
                delegator,
            } => {
                write!(f, "missing cursor ({validator:?}, {delegator:?})")
            }
            MissingHead { validator } => {
                write!(f, "missing validator head for {validator:?}")
            }
            GraphHistoryIncomplete => write!(f, "graph history is incomplete"),
            CountMismatch { validator, block } => {
                write!(f, "cursor count mismatch at ({validator:?}, {block})")
            }
            CountOverflow { validator, block } => {
                write!(f, "count overflow at ({validator:?}, {block})")
            }
            CountUnderflow { validator, block } => {
                write!(f, "count underflow at ({validator:?}, {block})")
            }
            CheckpointRegression { current, next } => {
                write!(f, "checkpoint regressed {current} -> {next}")
            }
            MissingStaleHead { validator } => {
                write!(f, "missing stale head marker for validator {validator:?}")
            }
            StaleHeadConflict { validator } => {
                write!(
                    f,
                    "stale validator head still references a live node for {validator:?}"
                )
            }
            ZeroDenominator => write!(f, "total_stake is zero"),
            ArithmeticUnderflow { left, right } => write!(f, "{left} < {right}"),
        }
    }
}

impl std::error::Error for DposRewardGraphError {}
