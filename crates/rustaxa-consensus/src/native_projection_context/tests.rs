use super::*;
use crate::concrete_state_projection::{FinalChainConcreteInvocation, concrete_state_bytes_digest};
use crate::native_session::{FinalChainNativeInvocationId, FinalChainNativeValue};

fn test_receipt(tx: u32, events: Vec<FinalChainLifecycleEvent>) -> FinalChainLifecycleReceipt {
    FinalChainLifecycleReceipt {
        logical_state: None,
        transaction_position: tx,
        transaction_hash: [tx as u8; 32],
        token: u64::from(tx) + 1,
        event_count: events.len(),
        events,
    }
}

fn test_simple_lifecycle(context: &mut FinalChainNativeProjectionContext) {
    let mut grouped: BTreeMap<u32, Vec<FinalChainLifecycleEvent>> = BTreeMap::new();
    for call in &context.invocations {
        let transaction = call.request.id.transaction.as_u32();
        let sequence = call.request.id.sequence;
        grouped.entry(transaction).or_default().extend([
            FinalChainLifecycleEvent::NativeStarted {
                transaction,
                sequence,
            },
            FinalChainLifecycleEvent::NativeObserved {
                transaction,
                sequence,
            },
        ]);
    }
    context.lifecycle = grouped
        .into_iter()
        .map(|(tx, mut events)| {
            let observations = events.len() / 2;
            events.push(FinalChainLifecycleEvent::TransactionEnd { observations });
            test_receipt(tx, events)
        })
        .collect();
}

pub(super) fn fixture() -> (
    FinalChainNativeProjectionContext,
    FinalChainConcreteStateProjection,
) {
    let request = FinalChainNativeRequest {
        id: FinalChainNativeInvocationId {
            transaction: 0_u32.into(),
            sequence: 0,
        },
        period: 1_u64.into(),
        depth: 1,
        kind: FinalChainNativeCallKind::Call,
        is_static: true,
        caller: [0x31; 20],
        contract: crate::final_chain::DPOS_CONTRACT_ADDRESS,
        state_address: crate::final_chain::DPOS_CONTRACT_ADDRESS,
        value: FinalChainNativeValue::new((BigUint::from(1_u8) << 264) + BigUint::from(7_u8)),
        input: vec![1, 2, 3, 4],
        supplied_gas: 20_000_u64.into(),
    };
    let mut projection = FinalChainConcreteStateProjection::default();
    projection.post_transaction_state.period = 1;
    projection.invocations.push(FinalChainConcreteInvocation {
        depth: request.depth,
        caller: request.caller,
        contract: request.contract,
        value: request.value.value().to_bytes_be(),
        input: request.input.clone(),
        supplied_gas: request.supplied_gas.as_u64(),
        ..Default::default()
    });
    let context = FinalChainNativeProjectionContext {
        request_id: [5; 32],
        projection_hash: concrete_state_bytes_digest(&encode_concrete_state_projection(
            &projection,
        )),
        lifecycle: vec![test_receipt(
            0,
            vec![
                FinalChainLifecycleEvent::NativeStarted {
                    transaction: 0,
                    sequence: 0,
                },
                FinalChainLifecycleEvent::NativeObserved {
                    transaction: 0,
                    sequence: 0,
                },
                FinalChainLifecycleEvent::TransactionEnd { observations: 1 },
            ],
        )],
        rewards: FinalChainNativeRewardsContext::default(),
        invocations: vec![FinalChainNativeInvocationContext {
            request,
            accounts: vec![(
                [0x31; 20],
                FinalChainNativeAccount {
                    exists: true,
                    nonce: rustaxa_types::FinalChainNonce::from_u64(3),
                    balance: -(num_bigint::BigInt::from(1_u8) << 280_usize),
                },
            )],
            raw_reads: Vec::new(),
            ordinary_mutations: Vec::new(),
            raw_mutations: Vec::new(),
        }],
    };
    (context, projection)
}

mod binding;
mod lifecycle;
