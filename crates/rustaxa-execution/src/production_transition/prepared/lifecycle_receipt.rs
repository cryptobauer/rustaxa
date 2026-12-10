//! Converts journal events into the finalized transaction lifecycle receipt.

use anyhow::Result;
use rustaxa_consensus::native_projection_context::{
    FinalChainLifecycleEvent, FinalChainLifecycleReceipt,
};

use crate::period_kernel::PeriodTransactionOutput;

#[cfg(all(test, feature = "production_integration_test"))]
pub(in crate::production_transition) fn lifecycle_receipt(
    output: &PeriodTransactionOutput,
) -> Result<FinalChainLifecycleReceipt> {
    lifecycle_receipt_with_state(output, None)
}

pub(super) fn lifecycle_receipt_with_state(
    output: &PeriodTransactionOutput,
    logical_state: Option<rustaxa_consensus::concrete_state_projection::FinalChainConcreteState>,
) -> Result<FinalChainLifecycleReceipt> {
    use FinalChainLifecycleEvent as Domain;
    use rustaxa_evm::journal::JournalLifecycleEvent as Event;
    let receipt = output
        .lifecycle_receipt
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("PRODUCTION_LIFECYCLE_RECEIPT_MISSING"))?;
    let events: Vec<_> = receipt
        .events()
        .iter()
        .map(|event| match *event {
            Event::FrameOpened { parent } => Domain::FrameOpened { parent },
            Event::AccountCreated {
                address,
                frame,
                saved_absent,
            } => Domain::AccountCreated {
                address,
                frame,
                saved_absent,
            },
            Event::NativeStarted { id } => Domain::NativeStarted {
                transaction: id.transaction.as_u32(),
                sequence: id.sequence,
            },
            Event::NativeObserved { id } => Domain::NativeObserved {
                transaction: id.transaction.as_u32(),
                sequence: id.sequence,
            },
            Event::NativeInputChanged {
                source,
                address,
                key,
                previous,
                value,
            } => Domain::NativeInputChanged {
                sequence: source.sequence,
                address,
                key,
                previous,
                value,
            },
            Event::TransactionEnd { observations } => Domain::TransactionEnd { observations },
            Event::AccountReset {
                address,
                creation,
                rollback_frame,
            } => Domain::AccountReset {
                address,
                creation,
                rollback_frame,
            },
        })
        .collect();
    Ok(FinalChainLifecycleReceipt {
        logical_state,
        transaction_position: output.transaction.position.as_u32(),
        transaction_hash: output.transaction.hash,
        token: receipt.token_value(),
        event_count: events.len(),
        events,
    })
}
