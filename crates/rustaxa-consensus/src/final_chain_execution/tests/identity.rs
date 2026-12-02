//! Checks the request identity preimage and canonical result values.

use super::*;

#[test]
fn typed_bloom_preserves_external_evm_publication_plan_id() {
    let (_session, _commit_plan, publication_plan) = external_evm_state_commit_session();
    assert_eq!(
        final_chain_external_evm_publication_plan_id(&publication_plan),
        [
            71, 13, 54, 177, 27, 148, 170, 187, 63, 4, 38, 175, 50, 50, 174, 252, 61, 25, 189, 147,
            237, 60, 96, 145, 90, 126, 38, 159, 89, 33, 125, 225,
        ]
    );
}

#[test]
fn execution_request_id_covers_fixed_gas_price_and_canonical_nonce_bytes() {
    let metadata = rustaxa_types::PbftBlockMetadata {
        author: H160::from_low_u64_be(1),
        period: 2u64,
        timestamp: 3,
        extra_data: Vec::new(),
    };
    let mut transaction = FinalChainEvmTransactionInput {
        position: 0.into(),
        hash: [4; 32],
        sender: [5; 20],
        receiver: None,
        nonce: FinalChainNonce::from_u64(u64::MAX),
        value: U256::zero().into(),
        gas_price: U256::zero().into(),
        gas_limit: 21_000.into(),
        data: Vec::new(),
        rlp: Vec::new(),
        kind: 0,
        is_system: false,
    };
    transaction.gas_price = FinalChainGasPrice::try_from(&[1][..]).unwrap();
    transaction.value = FinalChainTransactionValue::try_from(&[2][..]).unwrap();
    let legacy_width_id = execution_request_id(
        FinalChainBlockNumber::new(metadata.period),
        &metadata,
        1_000_000.into(),
        test_prior_state(),
        &[transaction.clone()],
    );
    let mut fixed_width = transaction.clone();
    let mut fixed_bytes = [0; 32];
    fixed_bytes[31] = 1;
    fixed_width.gas_price = FinalChainGasPrice::from_be_bytes(fixed_bytes);
    let mut fixed_value = [0; 32];
    fixed_value[31] = 2;
    fixed_width.value = FinalChainTransactionValue::try_from(fixed_value.as_slice()).unwrap();
    assert_eq!(
        legacy_width_id,
        execution_request_id(
            FinalChainBlockNumber::new(metadata.period),
            &metadata,
            1_000_000.into(),
            test_prior_state(),
            &[fixed_width.clone()],
        )
    );
    transaction.nonce = transaction.nonce.next();
    let widened_id = execution_request_id(
        FinalChainBlockNumber::new(metadata.period),
        &metadata,
        1_000_000.into(),
        test_prior_state(),
        &[transaction],
    );
    assert_ne!(legacy_width_id, widened_id);
    let mut other_prior = test_prior_state();
    other_prior.state_root[0] ^= 0xff;
    assert_ne!(
        legacy_width_id,
        execution_request_id(
            FinalChainBlockNumber::new(metadata.period),
            &metadata,
            1_000_000.into(),
            other_prior,
            &[fixed_width],
        )
    );
}

#[test]
fn execution_request_id_preserves_minimal_zero_gas_system_preimage() {
    let metadata = rustaxa_types::PbftBlockMetadata {
        author: H160::from_low_u64_be(1),
        period: 2u64,
        timestamp: 3,
        extra_data: Vec::new(),
    };
    let transaction = FinalChainEvmTransactionInput {
        position: 0.into(),
        hash: [9; 32],
        sender: rustaxa_types::TARAXA_SYSTEM_ACCOUNT,
        receiver: Some([8; 20]),
        nonce: FinalChainNonce::from_u64(4),
        value: U256::zero().into(),
        gas_price: FinalChainGasPrice::zero(),
        gas_limit: 100_000.into(),
        data: vec![7, 6],
        rlp: vec![5],
        kind: FINAL_CHAIN_EXECUTION_TX_KIND_SYSTEM,
        is_system: true,
    };
    let request_id = execution_request_id(
        FinalChainBlockNumber::new(metadata.period),
        &metadata,
        1_000_000.into(),
        test_prior_state(),
        &[transaction],
    );
    assert_ne!(request_id, [0; 32]);
}
