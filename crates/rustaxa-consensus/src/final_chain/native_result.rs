//! Models native transaction execution, receipts, and contract outcomes.

use super::*;

/// Result of applying the Rust native-transfer subset for one final-chain block.
pub(super) struct NativeExecution {
    pub(super) accounts: HashMap<[u8; 20], Account>,
    pub(super) receipts: Vec<NativeReceipt>,
    pub(super) gas_used: FinalChainGas,
    pub(super) transaction_fees: Vec<([u8; 32], DposTokenAmount)>,
    pub(super) dpos_snapshot: DposSnapshot,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct NativeReceipt {
    pub(super) status_code: u8,
    pub(super) gas_used: FinalChainGas,
    pub(super) cumulative_gas_used: FinalChainGas,
    pub(super) logs: Vec<ReceiptLog>,
    pub(super) new_contract_address: Option<[u8; 20]>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ReceiptLog {
    pub(super) address: [u8; 20],
    pub(super) topics: Vec<[u8; 32]>,
    pub(super) data: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct DposApplyOutcome {
    pub(super) status_code: u8,
    pub(super) logs: Vec<ReceiptLog>,
    /// Contract return bytes produced during native execution. Direct EOA
    /// transactions discard these bytes when receipts are published, but
    /// retaining them here keeps read execution testable before that boundary.
    pub(super) code_retval: Vec<u8>,
    /// Exact legacy DPoS business error for mutation failures. Finalized
    /// receipts intentionally ignore this diagnostic while future call-style
    /// execution can expose it without conflating it with return bytes.
    pub(super) contract_error: Option<DposContractError>,
}

impl DposApplyOutcome {
    pub(super) fn success_with(logs: Vec<ReceiptLog>, code_retval: Vec<u8>) -> Self {
        Self {
            status_code: 1,
            logs,
            code_retval,
            contract_error: None,
        }
    }

    pub(super) fn success(logs: Vec<ReceiptLog>) -> Self {
        Self::success_with(logs, Vec::new())
    }

    pub(super) fn success_with_return(code_retval: Vec<u8>) -> Self {
        Self::success_with(Vec::new(), code_retval)
    }

    pub(super) fn contract_failure() -> Self {
        Self {
            status_code: 0,
            logs: Vec::new(),
            code_retval: Vec::new(),
            contract_error: None,
        }
    }

    pub(super) fn mutation_contract_failure(contract_error: DposContractError) -> Self {
        Self {
            status_code: 0,
            logs: Vec::new(),
            code_retval: Vec::new(),
            contract_error: Some(contract_error),
        }
    }
}

/// Normal legacy DPoS contract failures returned by mutation methods.
///
/// These values are consensus-visible diagnostics, not ABI return payloads.
/// Snapshot corruption, reward-graph faults, account inconsistencies, and
/// arithmetic invariant failures remain outer `anyhow::Error` values.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum DposContractError {
    NonExistentValidator,
    NonExistentDelegation,
    ExistentUndelegation,
    NonExistentUndelegation,
    LockedUndelegation,
    ExistentValidator,
    SameValidator,
    InvalidRedelegation,
    ValidatorsMaxStakeExceeded,
    InsufficientDelegation,
    WrongProof,
    WrongOwnerAcc,
    WrongVrfKey,
    ForbiddenCommissionChange,
    CommissionOverflow,
    MaxEndpointLengthExceeded,
    MaxDescriptionLengthExceeded,
    MethodNotSupported,
    LegacyMessage(String),
    ClaimAllValidator {
        source: Box<DposContractError>,
        validator: [u8; 20],
    },
}

impl DposContractError {
    /// Renders the byte-for-byte legacy Go error text for direct call results.
    #[allow(dead_code)]
    pub(super) fn legacy_message(&self) -> String {
        match self {
            Self::NonExistentValidator => "Validator does not exist".to_owned(),
            Self::NonExistentDelegation => "Delegation does not exist".to_owned(),
            Self::ExistentUndelegation => "Undelegation already exist".to_owned(),
            Self::NonExistentUndelegation => "Undelegation does not exist".to_owned(),
            Self::LockedUndelegation => "Undelegation is not yet ready to be withdrawn".to_owned(),
            Self::ExistentValidator => "Validator already exist".to_owned(),
            Self::SameValidator => "From and to validators are the same".to_owned(),
            Self::InvalidRedelegation => "Redelegation has to be more than 0".to_owned(),
            Self::ValidatorsMaxStakeExceeded => "Validator's max stake exceeded".to_owned(),
            Self::InsufficientDelegation => "Insufficient delegation".to_owned(),
            Self::WrongProof => "Wrong proof, validator address could not be recovered".to_owned(),
            Self::WrongOwnerAcc => "This account is not owner of specified validator".to_owned(),
            Self::WrongVrfKey => "Wrong vrf key specified in validator arguments".to_owned(),
            Self::ForbiddenCommissionChange => "Forbidden commission change".to_owned(),
            Self::CommissionOverflow => "Commission is bigger than maximum value".to_owned(),
            Self::MaxEndpointLengthExceeded => "Max endpoint length exceeded".to_owned(),
            Self::MaxDescriptionLengthExceeded => "Max description length exceeded".to_owned(),
            Self::MethodNotSupported => "Method not supported".to_owned(),
            Self::LegacyMessage(message) => message.clone(),
            Self::ClaimAllValidator { source, validator } => {
                format!(
                    "{} -> validator: 0x{}",
                    source.legacy_message(),
                    address_hex(validator)
                )
            }
        }
    }
}
