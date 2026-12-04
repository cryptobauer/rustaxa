//! Nested CREATE admission, address selection, and initcode setup.

use super::frame_result::{immediate_result, insert_create_result, spent_result};
use super::frame_trace::{frame_bytes, observe_frame_enter, omit_frame};
use super::{ActiveFrame, ExecutionDriverError, ParentInsertion, PendingFrameKind, big_uint};
use crate::frame::{CreateScheme, create_address};
use crate::journal::ExecutionJournal;
use crate::profile::ExecutionProfile;
use crate::trace::{ExecutionTraceObserver, TraceFrameEnter, TraceFrameKind};
use num_bigint::BigInt;
use revm::bytecode::Bytecode;
use revm::interpreter::interpreter::{EthInterpreter, ExtBytecode};
use revm::interpreter::{CallInput, CreateInputs, InputsImpl, InstructionResult, Interpreter};
use revm::primitives::hardfork::SpecId;
use revm::primitives::{Address, Bytes};
use rustaxa_types::concrete_state::execution::ConcreteExecutionRead;

pub(super) fn prepare_create_frame<R: ConcreteExecutionRead>(
    journal: &mut ExecutionJournal<R>,
    profile: ExecutionProfile,
    parent: &mut ActiveFrame,
    inputs: CreateInputs,
    observer: &mut Option<&mut dyn ExecutionTraceObserver>,
) -> Result<Option<ActiveFrame>, ExecutionDriverError> {
    let child_depth = parent.interpreter.input.depth.saturating_add(1);
    if child_depth > 1_024 {
        omit_frame(observer);
        insert_create_result(
            &mut parent.interpreter,
            [0_u8; 20],
            immediate_result(InstructionResult::CallTooDeep, inputs.gas_limit()),
        );
        return Ok(None);
    }

    let creator = inputs.caller().into_array();
    crate::journal::duration_journal_read_role(true, 5, creator);
    crate::journal::duration_journal_read_role(false, 5, creator);
    let value = big_uint(inputs.value());
    if creator != [0_u8; 20]
        && journal.account(creator)?.balance.value() < &BigInt::from(value.clone())
    {
        omit_frame(observer);
        insert_create_result(
            &mut parent.interpreter,
            [0_u8; 20],
            immediate_result(InstructionResult::OutOfFunds, inputs.gas_limit()),
        );
        return Ok(None);
    }

    let nonce = journal.account(creator)?.nonce;
    let scheme = match inputs.scheme() {
        revm::context_interface::CreateScheme::Create => CreateScheme::Create {
            nonce: nonce.clone(),
        },
        revm::context_interface::CreateScheme::Create2 { salt } => CreateScheme::Create2 {
            salt: salt.to_be_bytes(),
        },
        revm::context_interface::CreateScheme::Custom { .. } => {
            return Err(ExecutionDriverError::PendingFrameUnavailable(
                PendingFrameKind::Create,
            ));
        }
    };
    let attempted_address = create_address(creator, &scheme, inputs.init_code());
    journal.set_nonce(creator, nonce.next())?;
    let target = journal.account_metadata(attempted_address)?;
    if !target.nonce.is_zero() || target.code_size != 0 {
        omit_frame(observer);
        insert_create_result(
            &mut parent.interpreter,
            attempted_address,
            spent_result(InstructionResult::CreateCollision, inputs.gas_limit()),
        );
        return Ok(None);
    }

    let checkpoint = journal.checkpoint();
    let mutation = journal
        .set_nonce(
            attempted_address,
            rustaxa_types::FinalChainNonce::from_u64(1),
        )
        .and_then(|()| journal.subtract_balance(creator, &value))
        .and_then(|()| journal.add_balance(attempted_address, &value));
    if let Err(error) = mutation {
        journal.revert_checkpoint(checkpoint)?;
        return Err(error.into());
    }

    observe_frame_enter(observer, |include_bytes| TraceFrameEnter {
        depth: u16::try_from(child_depth + 1).expect("bounded frame depth"),
        kind: match scheme {
            CreateScheme::Create { .. } => TraceFrameKind::Create,
            CreateScheme::Create2 { .. } => TraceFrameKind::Create2,
        },
        caller: creator,
        state_address: attempted_address,
        code_address: None,
        gas: inputs.gas_limit(),
        value: value.to_bytes_be(),
        input: frame_bytes(include_bytes, inputs.init_code()),
        code: frame_bytes(include_bytes, inputs.init_code()),
        precompile: false,
    });
    let child_memory = parent.interpreter.memory.new_child_context();
    let mut interpreter = Interpreter::<EthInterpreter>::new(
        child_memory,
        ExtBytecode::new(Bytecode::new_legacy(inputs.init_code().clone())),
        InputsImpl {
            target_address: Address::from(attempted_address),
            bytecode_address: None,
            caller_address: Address::from(creator),
            input: CallInput::Bytes(Bytes::new()),
            call_value: inputs.value(),
            depth: child_depth,
        },
        false,
        SpecId::ISTANBUL,
        inputs.gas_limit(),
    );
    profile.configure_interpreter(&mut interpreter);
    Ok(Some(ActiveFrame {
        memory: journal.native_memory_frame(),
        interpreter,
        insertion: ParentInsertion::Create {
            checkpoint,
            attempted_address,
        },
        full_value: value,
        last_opcode: 0,
        trace_cost: 0,
    }))
}
