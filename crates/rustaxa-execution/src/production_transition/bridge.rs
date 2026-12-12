//! Derive bridge system transactions from the prior state.

use super::*;

pub(super) fn bridge_system_transactions(
    context: &mut ApplicationTransitionContext<'_>,
) -> Result<Vec<Vec<u8>>> {
    use rustaxa_evm::{envelope::EnvelopeRules, simulation::SimulationBinding};
    use rustaxa_types::SYSTEM_ACCOUNT;
    const SHOULD_FINALIZE_EPOCH: [u8; 4] = [0x56, 0x70, 0x41, 0xcd];
    let Some(simulation) = context.take_bridge_simulation() else {
        return Ok(Vec::new());
    };
    let (bridge, readers, phase, cornus) = context.bridge_simulation_inputs();
    let request = context.request();
    let facts = request.context().facts();
    let prior = facts.prior;
    let header = context.bridge_simulation_header()?;
    let header = rlp::Rlp::new(&header);
    ensure!(
        header.val_at::<u64>(7)? == prior.period.as_u64()
            && header.val_at::<ethereum_types::H256>(3)?.0 == prior.state_root,
        "PRODUCTION_BRIDGE_CHECKPOINT_HEADER_MISMATCH"
    );
    let transaction = ExecutionTransaction {
        position: 0_u32.into(),
        hash: [0; 32],
        sender: [0; 20],
        receiver: Some(bridge),
        nonce: Default::default(),
        gas_price: ExecutionGasPrice::new(1_u8.into()),
        gas_limit: 10_000_000.into(),
        value: ExecutionValue::new(Default::default()),
        input: SHOULD_FINALIZE_EPOCH.to_vec(),
        canonical_rlp: None,
        kind: ExecutionTransactionKind::Call,
    };
    let execution = crate::production_dag_gas::simulate_at_checkpoint(
        readers,
        SimulationBinding {
            state: prior,
            block: ExecutionBlockContext {
                period: prior.period,
                timestamp: header.val_at(10)?,
                author: header.val_at::<ethereum_types::H160>(2)?.0,
                gas_limit: header.val_at::<u64>(8)?.into(),
                chain_id: facts.schedule.chain_id(),
                difficulty: Default::default(),
            },
            profile: historical_profile(phase)
                .with_correction_stage(facts.schedule.correction_stage(prior.period)),
            envelope_rules: EnvelopeRules { cornus },
        },
        simulation,
        |number| context.block_hash(number),
        |period, address| context.is_native(period, address),
        &transaction,
    )
    .map_err(crate::production_dag_gas::FinalizedSimulationError::during_bridge_system_read)?;
    let data = match execution {
        TransactionExecutionResult::Executed(result) => result.output,
        TransactionExecutionResult::ConsensusFailure(result) => result.output,
    };
    ensure!(data.len() <= 32, "PRODUCTION_BRIDGE_SYSTEM_BOOL_WIDTH");
    if data.iter().all(|byte| *byte == 0) {
        return Ok(Vec::new());
    }
    let nonce = match readers.account_at(prior, SYSTEM_ACCOUNT)? {
        ConcreteRead::Present(row) => row.account.nonce,
        ConcreteRead::Absent | ConcreteRead::Tombstone => Default::default(),
    };
    Ok(
        plan_external_evm_system_transactions(FinalChainSystemTransactionPlanFact {
            request_id: request.digest(),
            period: facts.period,
            is_pillar_block_period: true,
            bridge_contract_address: bridge,
            bridge_contract_found: true,
            bridge_contract_has_code: true,
            should_finalize_epoch: true,
            system_account_nonce: nonce,
            block_gas_limit: facts.gas_limit.into(),
        })?
        .transactions,
    )
}
