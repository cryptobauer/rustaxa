//! Converts requests, mutations, outcomes, and errors at the native execution port.

use rustaxa_consensus::native_session::{
    FinalChainNativeCallKind, FinalChainNativeInvocationId, FinalChainNativeOrdinaryMutation,
    FinalChainNativeOutcome, FinalChainNativeRawMutation, FinalChainNativeRawOperation,
    FinalChainNativeRequest, FinalChainNativeSessionError, FinalChainNativeStateReadError,
    FinalChainNativeStatus, FinalChainNativeValue,
};
use rustaxa_evm::contracts::{
    ExecutionBalance, ExecutionLog, NativeCallKind, NativeContractFailure, NativeInvocation,
    NativeInvocationId, NativeJournalReadError, NativeOrdinaryAccountMutation, NativeOutcome,
    NativePortError, NativeRawMutation, NativeRawOperation, NativeRawValue, NativeStatus,
};

pub(super) fn native_alias(
    alias: rustaxa_consensus::native_session::FinalChainNativeInputAlias,
) -> rustaxa_evm::contracts::NativeInputAlias {
    use rustaxa_consensus::native_session::FinalChainNativeInputAliasScope as C;
    use rustaxa_evm::contracts::NativeInputAliasScope as E;
    rustaxa_evm::contracts::NativeInputAlias {
        scope: match alias.scope {
            C::OwnedInputOnly => E::OwnedInputOnly,
            C::SharedJournal => E::SharedJournal,
        },
        address: alias.address,
        key: alias.key,
        offset: alias.offset,
        length: alias.length,
    }
}

pub(super) fn native_input_mutation(
    mutation: rustaxa_consensus::native_session::FinalChainNativeInputMutation,
) -> rustaxa_evm::contracts::NativeInputMutation {
    rustaxa_evm::contracts::NativeInputMutation {
        offset: mutation.offset,
        expected: mutation.expected,
        replacement: mutation.replacement,
    }
}

pub(super) fn consensus_request(invocation: &NativeInvocation) -> FinalChainNativeRequest {
    FinalChainNativeRequest {
        id: consensus_id(invocation.id),
        period: invocation.period,
        depth: invocation.depth,
        kind: match invocation.kind {
            NativeCallKind::Call => FinalChainNativeCallKind::Call,
            NativeCallKind::CallCode => FinalChainNativeCallKind::CallCode,
            NativeCallKind::DelegateCall => FinalChainNativeCallKind::DelegateCall,
            NativeCallKind::StaticCall => FinalChainNativeCallKind::StaticCall,
        },
        is_static: invocation.is_static,
        caller: invocation.caller,
        contract: invocation.contract,
        state_address: invocation.state_address,
        value: FinalChainNativeValue::new(invocation.value.value().clone()),
        input: invocation.input.clone(),
        supplied_gas: invocation.supplied_gas,
    }
}

pub(super) fn consensus_id(id: NativeInvocationId) -> FinalChainNativeInvocationId {
    FinalChainNativeInvocationId {
        transaction: id.transaction,
        sequence: id.sequence,
    }
}

pub(super) fn native_id(id: FinalChainNativeInvocationId) -> NativeInvocationId {
    NativeInvocationId {
        transaction: id.transaction,
        sequence: id.sequence,
    }
}

pub(super) fn native_outcome(
    outcome: &FinalChainNativeOutcome,
) -> Result<NativeOutcome, NativePortError> {
    Ok(NativeOutcome {
        status: native_status(&outcome.status),
        gas_used: outcome.gas_used,
        output: outcome.output.clone(),
        account_mutations: ordinary_mutations(&outcome.account_mutations),
        raw_mutations: raw_mutations(&outcome.raw_mutations)?,
        logs: outcome
            .logs
            .iter()
            .map(|log| ExecutionLog {
                address: log.address,
                topics: log.topics.clone(),
                data: log.data.clone(),
            })
            .collect(),
        diagnostic: None,
    })
}

fn native_status(status: &FinalChainNativeStatus) -> NativeStatus {
    match status {
        FinalChainNativeStatus::Success => NativeStatus::Success,
        FinalChainNativeStatus::ContractFailure { error } => {
            NativeStatus::ContractFailure(NativeContractFailure {
                error: error.clone(),
            })
        }
    }
}

pub(crate) fn ordinary_mutations(
    mutations: &[FinalChainNativeOrdinaryMutation],
) -> Vec<NativeOrdinaryAccountMutation> {
    mutations
        .iter()
        .map(|mutation| match mutation {
            FinalChainNativeOrdinaryMutation::NonceReplace {
                address,
                expected_exists,
                expected,
                replacement,
            } => NativeOrdinaryAccountMutation::Nonce {
                address: *address,
                expected_exists: *expected_exists,
                expected: expected.clone(),
                replacement: replacement.clone(),
            },
            FinalChainNativeOrdinaryMutation::EnsureExists {
                address,
                expected_exists,
            } => NativeOrdinaryAccountMutation::EnsureExists {
                address: *address,
                expected_exists: *expected_exists,
            },
            FinalChainNativeOrdinaryMutation::Touch {
                address,
                expected_exists,
            } => NativeOrdinaryAccountMutation::Touch {
                address: *address,
                expected_exists: *expected_exists,
            },
            FinalChainNativeOrdinaryMutation::BalanceReplace {
                address,
                expected_exists,
                expected,
                replacement,
            } => NativeOrdinaryAccountMutation::Balance {
                address: *address,
                expected_exists: *expected_exists,
                expected: ExecutionBalance::new(expected.clone()),
                replacement: ExecutionBalance::new(replacement.clone()),
            },
        })
        .collect()
}

pub(crate) fn raw_mutations(
    mutations: &[FinalChainNativeRawMutation],
) -> Result<Vec<NativeRawMutation>, NativePortError> {
    mutations
        .iter()
        .map(|mutation| {
            let operation = match &mutation.operation {
                FinalChainNativeRawOperation::Put(value) => NativeRawOperation::Put(
                    NativeRawValue::new(value.as_bytes().to_vec())
                        .map_err(|error| NativePortError::Infrastructure(error.to_string()))?,
                ),
                FinalChainNativeRawOperation::Delete => NativeRawOperation::Delete,
            };
            Ok(NativeRawMutation {
                address: mutation.address,
                key: mutation.key,
                expected: mutation.expected.clone(),
                operation,
            })
        })
        .collect()
}

pub(super) fn native_port_error(error: FinalChainNativeSessionError) -> NativePortError {
    match error {
        FinalChainNativeSessionError::OutOfSequence { expected, actual } => {
            NativePortError::OutOfSequence { expected, actual }
        }
        FinalChainNativeSessionError::QuoteMismatch => NativePortError::QuoteMismatch,
        FinalChainNativeSessionError::StateRead(error) => NativePortError::Journal(match error {
            FinalChainNativeStateReadError::State(error) => NativeJournalReadError::State(error),
            FinalChainNativeStateReadError::Invariant(error) => {
                NativeJournalReadError::Invariant(error)
            }
        }),
        FinalChainNativeSessionError::MalformedNestedSlashingProof(error) => {
            NativePortError::MalformedNestedSlashingProof(error)
        }
        error => NativePortError::Domain(error.to_string()),
    }
}
