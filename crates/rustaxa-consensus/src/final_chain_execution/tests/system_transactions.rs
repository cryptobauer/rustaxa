//! Checks system transaction policy, identity, and canonical request bytes.

use super::*;

#[test]
fn system_fact_identity_mismatch_prevents_planning() {
    let valid = system_transaction_plan_fact();
    let request = FinalChainSystemTransactionFactsRequest {
        request_id: valid.request_id,
        period: valid.period,
        ..Default::default()
    };
    for wrong_period in [false, true] {
        let mut facts = valid.clone();
        if wrong_period {
            facts.period = 10.into();
        } else {
            facts.request_id = [0x43; 32];
        }
        let mut planned = false;
        let result = bind_system_transaction_facts(&request, facts).and_then(|facts| {
            planned = true;
            plan_external_evm_system_transactions(facts)
        });
        assert_eq!(
            result.unwrap_err().to_string(),
            "FINAL_CHAIN_SYSTEM_FACTS_IDENTITY_MISMATCH"
        );
        assert!(!planned);
    }
}

#[test]
fn system_fact_policy_is_bound_by_native_owner() {
    let facts = system_transaction_plan_fact();
    let request = FinalChainSystemTransactionFactsRequest {
        request_id: facts.request_id,
        period: facts.period,
        is_pillar_block_period: false,
        bridge_contract_address: [0x88; 20],
        block_gas_limit: 500_000.into(),
    };
    let mut expected = facts.clone();
    expected.is_pillar_block_period = request.is_pillar_block_period;
    expected.bridge_contract_address = request.bridge_contract_address;
    expected.block_gas_limit = request.block_gas_limit;
    let bound = bind_system_transaction_facts(&request, facts).unwrap();
    assert_eq!(bound, expected);
    assert!(
        plan_external_evm_system_transactions(bound)
            .unwrap()
            .transactions
            .is_empty()
    );
}

#[test]
fn external_evm_system_transaction_planner_emits_finalize_epoch_rlp() {
    let fact = system_transaction_plan_fact();
    let plan = plan_external_evm_system_transactions(fact.clone()).unwrap();

    assert_eq!(plan.request_id, fact.request_id);
    assert_eq!(plan.period, fact.period);
    assert_eq!(plan.transactions.len(), 1);
    let envelope = LegacyTransactionEnvelope::decode_system(&plan.transactions[0]).unwrap();
    assert_eq!(
        envelope.sender,
        Some(H160::from(rustaxa_types::TARAXA_SYSTEM_ACCOUNT))
    );
    assert_eq!(
        envelope.nonce,
        U256::from_big_endian(&fact.system_account_nonce.to_bytes())
    );
    assert_eq!(envelope.gas_price, U256::zero());
    assert_eq!(envelope.gas, fact.block_gas_limit.as_u64());
    assert_eq!(
        envelope.receiver,
        Some(H160::from(fact.bridge_contract_address))
    );
    assert_eq!(envelope.value, U256::zero());
    assert_eq!(envelope.data, solidity_no_arg_call("finalizeEpoch()"));
    assert_eq!(envelope.chain_id, 0);
}

#[test]
fn external_evm_system_transaction_planner_gates_empty_cases() {
    for mutate in [
        |fact: &mut FinalChainSystemTransactionPlanFact| fact.is_pillar_block_period = false,
        |fact: &mut FinalChainSystemTransactionPlanFact| {
            fact.bridge_contract_found = false;
            fact.bridge_contract_has_code = false;
        },
        |fact: &mut FinalChainSystemTransactionPlanFact| fact.bridge_contract_has_code = false,
        |fact: &mut FinalChainSystemTransactionPlanFact| fact.should_finalize_epoch = false,
    ] {
        let mut fact = system_transaction_plan_fact();
        mutate(&mut fact);
        let plan = plan_external_evm_system_transactions(fact).unwrap();
        assert!(plan.transactions.is_empty());
    }
}

#[test]
fn external_evm_system_transaction_planner_rejects_nonce_above_u256() {
    let mut fact = system_transaction_plan_fact();
    fact.system_account_nonce = FinalChainNonce::from_bytes(&[0xff; 32]).unwrap().next();
    let err = plan_external_evm_system_transactions(fact).unwrap_err();
    assert_eq!(err.to_string(), "FINAL_CHAIN_SYSTEM_NONCE_EXCEEDS_U256");
}
