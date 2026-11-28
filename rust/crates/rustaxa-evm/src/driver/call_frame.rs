//! Pre-entry checks and dispatch for nested CALL-family frames.

use super::frame_result::{immediate_result, insert_call_result, insert_native_call_result};
use super::frame_trace::{observe_frame_enter, observe_frame_exit};
use super::stateless_dispatch::invoke_stateless;
use super::{
    ActiveFrame, ExecutionDriverError, NativeAddressClassifier, NativeExecution, NativeRoute,
    ParentInsertion, big_uint, classify_native, low_word_bytes,
};
use crate::contracts::{
    CodeExecutionStatus, ExecutionBlockContext, ExecutionValue, NativeCallKind, NativeInvocation,
    StatelessInvocation,
};
use crate::journal::ExecutionJournal;
use crate::native::{NativeAdapterError, invoke_native};
use crate::profile::TaraxaProfile;
use crate::trace::{ExecutionTraceObserver, TraceFrameEnter, TraceFrameExit, TraceFrameKind};
use num_bigint::BigInt;
use revm::bytecode::Bytecode;
use revm::interpreter::interpreter::{EthInterpreter, ExtBytecode};
use revm::interpreter::interpreter_types::MemoryTr;
use revm::interpreter::{
    CallInput, CallInputs, CallScheme as RevmCallScheme, InputsImpl, InstructionResult, Interpreter,
};
use revm::primitives::hardfork::SpecId;
use revm::primitives::{Address, Bytes, U256};
use rustaxa_types::FinalChainGas;
use rustaxa_types::concrete_state::execution::ConcreteExecutionRead;

#[allow(clippy::too_many_arguments)]
pub(super) fn prepare_call_frame<R: ConcreteExecutionRead, N: NativeAddressClassifier>(
    journal: &mut ExecutionJournal<R>,
    native_addresses: &N,
    block: &ExecutionBlockContext,
    profile: TaraxaProfile,
    parent: &mut ActiveFrame,
    inputs: CallInputs,
    transaction_position: rustaxa_types::FinalChainTransactionPosition,
    native: &mut Option<NativeExecution<'_>>,
    observer: &mut Option<&mut dyn ExecutionTraceObserver>,
) -> Result<Option<ActiveFrame>, ExecutionDriverError> {
    let input = if inputs.input.is_empty() {
        Bytes::new()
    } else {
        Bytes::copy_from_slice(&inputs.input.as_bytes_memory(&parent.interpreter.memory))
    };
    let child_depth = parent.interpreter.input.depth.saturating_add(1);
    if child_depth > 1_024 {
        insert_call_result(
            &mut parent.interpreter,
            immediate_result(InstructionResult::CallTooDeep, inputs.gas_limit),
            inputs.return_memory_offset,
        );
        return Ok(None);
    }

    let value = big_uint(inputs.value.get());
    if matches!(
        inputs.scheme,
        RevmCallScheme::Call | RevmCallScheme::CallCode
    ) {
        let caller = inputs.caller.into_array();
        let checked = inputs.caller != Address::ZERO;
        let balance = if checked {
            crate::journal::duration_journal_read_role(true, 2, caller);
            let account = journal.account(caller);
            crate::journal::duration_journal_read_role(false, 2, caller);
            Some(account?.balance)
        } else {
            None
        };
        let insufficient = balance
            .as_ref()
            .is_some_and(|balance| balance.value() < &BigInt::from(value.clone()));
        let opcode = if inputs.scheme == RevmCallScheme::Call {
            0xf1
        } else {
            0xf2
        };
        crate::journal::duration_journal_transfer_decision(
            crate::journal::DurationTransferDecisionObservation {
                depth: child_depth as u64,
                opcode,
                sender: caller,
                target: inputs.bytecode_address.into_array(),
                state_target: inputs.target_address.into_array(),
                amount: &value,
                balance: balance.as_ref().map(|balance| balance.value()),
                checked,
                allowed: !insufficient,
            },
        );
        if insufficient {
            insert_call_result(
                &mut parent.interpreter,
                immediate_result(InstructionResult::OutOfFunds, inputs.gas_limit),
                inputs.return_memory_offset,
            );
            return Ok(None);
        }
    }

    let code_address = inputs.bytecode_address.into_array();
    let kind = match inputs.scheme {
        RevmCallScheme::Call => TraceFrameKind::Call,
        RevmCallScheme::CallCode => TraceFrameKind::CallCode,
        RevmCallScheme::StaticCall => TraceFrameKind::StaticCall,
        RevmCallScheme::DelegateCall => TraceFrameKind::DelegateCall,
    };
    let depth = u16::try_from(child_depth + 1).expect("bounded frame depth");
    let enter = |code: &[u8], precompile: bool| TraceFrameEnter {
        depth,
        kind,
        caller: parent.interpreter.input.target_address.into_array(),
        state_address: inputs.target_address.into_array(),
        code_address: Some(code_address),
        gas: inputs.gas_limit,
        value: inputs.value.get().to_be_bytes::<32>().to_vec(),
        input: input.to_vec(),
        code: code.to_vec(),
        precompile,
    };
    let empty_exit = || TraceFrameExit {
        depth,
        supplied_gas: inputs.gas_limit,
        remaining_gas: inputs.gas_limit,
        error: None,
        output: Vec::new(),
    };
    let route = classify_native(
        native_addresses,
        native.as_ref(),
        block.period,
        code_address,
        profile,
    )?;
    if route == NativeRoute::Unsupported {
        return Err(ExecutionDriverError::NativeCallUnavailable {
            address: code_address,
        });
    }
    if route != NativeRoute::Ordinary {
        crate::journal::duration_journal_read_role(true, 1, code_address);
    }
    let metadata = journal.account_metadata(code_address);
    if route != NativeRoute::Ordinary {
        crate::journal::duration_journal_read_role(false, 1, code_address);
    }
    let metadata = metadata?;
    if route == NativeRoute::Ordinary
        && inputs.scheme == RevmCallScheme::Call
        && value == num_bigint::BigUint::default()
        && !metadata.exists
    {
        observe_frame_enter(observer, || enter(&[], false));
        observe_frame_exit(observer, empty_exit);
        insert_call_result(
            &mut parent.interpreter,
            immediate_result(InstructionResult::Stop, inputs.gas_limit),
            inputs.return_memory_offset,
        );
        return Ok(None);
    }

    let checkpoint = journal.checkpoint();
    let mutation = match inputs.scheme {
        RevmCallScheme::Call => journal
            .subtract_balance(inputs.caller.into_array(), &value)
            .and_then(|()| journal.add_balance(inputs.target_address.into_array(), &value)),
        RevmCallScheme::StaticCall => journal.add_balance(
            inputs.target_address.into_array(),
            &num_bigint::BigUint::default(),
        ),
        RevmCallScheme::CallCode | RevmCallScheme::DelegateCall => Ok(()),
    };
    if let Err(error) = mutation {
        journal.revert_checkpoint(checkpoint)?;
        return Err(error.into());
    }

    let full_value = if inputs.scheme == RevmCallScheme::DelegateCall {
        parent.full_value.clone()
    } else {
        value
    };
    if route != NativeRoute::Ordinary
        && observer
            .as_ref()
            .is_some_and(|observer| observer.call_frames())
    {
        let code = journal.account_code(code_address)?;
        observe_frame_enter(observer, || enter(&code, true));
    }
    let native_outcome = match route {
        NativeRoute::Consensus => {
            let native = native
                .as_mut()
                .expect("consensus route has native execution");
            let id = match native.sequence.allocate(block.period, transaction_position) {
                Ok(id) => id,
                Err(error) => {
                    journal.revert_checkpoint(checkpoint)?;
                    return Err(error);
                }
            };
            let invocation = NativeInvocation {
                id,
                period: block.period,
                depth: u16::try_from(child_depth).expect("bounded frame depth"),
                kind: native_call_kind(inputs.scheme),
                is_static: inputs.is_static,
                caller: inputs.caller.into_array(),
                contract: code_address,
                state_address: inputs.target_address.into_array(),
                value: ExecutionValue::new(full_value.clone()),
                input: input.to_vec(),
                supplied_gas: FinalChainGas::new(inputs.gas_limit),
            };
            Some(invoke_native(journal, native.port, &invocation).map_err(Into::into))
        }
        NativeRoute::Stateless(primitive) => {
            let id = match native
                .as_mut()
                .expect("stateless route has native execution")
                .stateless_sequence
                .allocate(transaction_position)
            {
                Ok(id) => id,
                Err(error) => {
                    journal.revert_checkpoint(checkpoint)?;
                    return Err(error);
                }
            };
            Some(invoke_stateless(
                primitive,
                StatelessInvocation {
                    id,
                    period: block.period,
                    depth: u16::try_from(child_depth).expect("bounded frame depth"),
                    kind: native_call_kind(inputs.scheme),
                    is_static: inputs.is_static,
                    caller: inputs.caller.into_array(),
                    contract: code_address,
                    state_address: inputs.target_address.into_array(),
                    value: ExecutionValue::new(full_value.clone()),
                    input: input.to_vec(),
                    supplied_gas: FinalChainGas::new(inputs.gas_limit),
                },
                profile,
            ))
        }
        NativeRoute::Ordinary | NativeRoute::Unsupported => None,
    };
    if let Some(outcome) = native_outcome {
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(error) => {
                journal.revert_checkpoint(checkpoint)?;
                return Err(error);
            }
        };
        if !outcome.input_mutations.is_empty()
            && let CallInput::SharedBuffer(range) = &inputs.input
        {
            let local = range
                .start
                .checked_sub(parent.interpreter.memory.local_memory_offset())
                .ok_or(ExecutionDriverError::Native(
                    NativeAdapterError::InputMutation {
                        offset: range.start,
                    },
                ))?;
            let mut memory = parent.interpreter.memory.context_memory_mut();
            let mut updates = std::collections::BTreeMap::new();
            for mutation in &outcome.input_mutations {
                let offset =
                    local
                        .checked_add(mutation.offset)
                        .ok_or(ExecutionDriverError::Native(
                            NativeAdapterError::InputMutation {
                                offset: mutation.offset,
                            },
                        ))?;
                let byte = memory.get_mut(offset).ok_or(ExecutionDriverError::Native(
                    NativeAdapterError::InputMutation { offset },
                ))?;
                if updates.get(&offset).copied().unwrap_or(*byte) != mutation.expected {
                    return Err(ExecutionDriverError::Native(
                        NativeAdapterError::InputMutation { offset },
                    ));
                }
                updates.insert(offset, mutation.replacement);
            }
            for (offset, replacement) in updates {
                memory[offset] = replacement;
            }
        }
        if !outcome.input_aliases.is_empty()
            && let CallInput::SharedBuffer(range) = &inputs.input
        {
            if outcome
                .input_aliases
                .iter()
                .any(|alias| alias.scope == crate::contracts::NativeInputAliasScope::OwnedInputOnly)
            {
                journal.revert_checkpoint(checkpoint)?;
                return Err(ExecutionDriverError::Native(
                    NativeAdapterError::InputAliasLifetime,
                ));
            }
            let local = range
                .start
                .checked_sub(parent.interpreter.memory.local_memory_offset())
                .ok_or(ExecutionDriverError::Native(
                    NativeAdapterError::InputMutation {
                        offset: range.start,
                    },
                ))?;
            journal.synchronize_native_memory(
                &mut parent.memory,
                &parent.interpreter.memory.context_memory(),
            );
            for alias in &outcome.input_aliases {
                let start = local
                    .checked_add(alias.offset)
                    .ok_or(ExecutionDriverError::Native(
                        NativeAdapterError::InputMutation {
                            offset: alias.offset,
                        },
                    ))?;
                let end = start
                    .checked_add(alias.length)
                    .ok_or(ExecutionDriverError::Native(
                        NativeAdapterError::InputMutation {
                            offset: alias.offset,
                        },
                    ))?;
                if alias
                    .offset
                    .checked_add(alias.length)
                    .is_none_or(|end| end > range.len())
                    || !journal.bind_native_input(
                        alias,
                        &parent.memory,
                        start..end,
                        &parent.interpreter.memory.context_memory(),
                    )
                {
                    return Err(ExecutionDriverError::Native(
                        NativeAdapterError::InputMutation {
                            offset: alias.offset,
                        },
                    ));
                }
            }
        }
        crate::journal::duration_journal_no_refund(
            checkpoint,
            outcome.status == CodeExecutionStatus::Success,
            0,
        );
        if outcome.status == CodeExecutionStatus::Success {
            journal.commit_checkpoint(checkpoint)?;
        } else {
            journal.revert_checkpoint(checkpoint)?;
        }
        observe_frame_exit(observer, || TraceFrameExit {
            depth,
            supplied_gas: inputs.gas_limit,
            remaining_gas: inputs.gas_limit - outcome.gas_left.as_u64(),
            error: match &outcome.status {
                CodeExecutionStatus::Success => None,
                CodeExecutionStatus::Failure(error) => Some(error.clone()),
            },
            output: outcome.output.clone(),
        });
        insert_native_call_result(
            &mut parent.interpreter,
            outcome,
            inputs.return_memory_offset,
        );
        return Ok(None);
    }

    let code = match journal.account_code(code_address) {
        Ok(code) => code,
        Err(error) => {
            journal.revert_checkpoint(checkpoint)?;
            return Err(error.into());
        }
    };
    observe_frame_enter(observer, || enter(&code, false));
    if code.is_empty() {
        observe_frame_exit(observer, empty_exit);
        crate::journal::duration_journal_no_refund(checkpoint, true, 1);
        journal.commit_checkpoint(checkpoint)?;
        insert_call_result(
            &mut parent.interpreter,
            immediate_result(InstructionResult::Stop, inputs.gas_limit),
            inputs.return_memory_offset,
        );
        return Ok(None);
    }

    let child_memory = parent.interpreter.memory.new_child_context();
    let code_hash = revm::primitives::keccak256(&code);
    let mut interpreter = Interpreter::<EthInterpreter>::new(
        child_memory,
        ExtBytecode::new_with_hash(Bytecode::new_legacy(Bytes::from(code)), code_hash),
        InputsImpl {
            target_address: inputs.target_address,
            bytecode_address: Some(inputs.bytecode_address),
            caller_address: inputs.caller,
            input: CallInput::Bytes(input),
            call_value: U256::from_be_slice(&low_word_bytes(&full_value)),
            depth: child_depth,
        },
        inputs.is_static,
        SpecId::ISTANBUL,
        inputs.gas_limit,
    );
    profile.configure_interpreter(&mut interpreter);
    Ok(Some(ActiveFrame {
        memory: journal.native_memory_frame(),
        interpreter,
        insertion: ParentInsertion::Call {
            checkpoint,
            return_memory: inputs.return_memory_offset,
        },
        full_value,
        last_opcode: 0,
        trace_cost: 0,
    }))
}

const fn native_call_kind(scheme: RevmCallScheme) -> NativeCallKind {
    match scheme {
        RevmCallScheme::Call => NativeCallKind::Call,
        RevmCallScheme::CallCode => NativeCallKind::CallCode,
        RevmCallScheme::DelegateCall => NativeCallKind::DelegateCall,
        RevmCallScheme::StaticCall => NativeCallKind::StaticCall,
    }
}
