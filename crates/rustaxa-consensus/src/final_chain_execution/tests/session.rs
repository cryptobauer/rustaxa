//! Checks session mode, ordered inputs, and transaction count bounds.

use super::*;

#[test]
fn transaction_count_bounds_reject_before_external_session_actions() {
    assert!(validate_regular_transaction_count(u32::MAX as usize).is_ok());
    assert!(validate_combined_transaction_count(u32::MAX as usize, 0).is_ok());
    assert_eq!(
        validate_combined_transaction_count(u32::MAX as usize, 1),
        Err("FINAL_CHAIN_COMBINED_TRANSACTION_COUNT_EXCEEDS_U32")
    );
    assert_eq!(
        validate_combined_transaction_count(usize::MAX, 1),
        Err("FINAL_CHAIN_COMBINED_TRANSACTION_COUNT_EXCEEDS_U32")
    );

    let Ok(overflow_count) = usize::try_from(u64::from(u32::MAX) + 1) else {
        return;
    };
    assert_eq!(
        validate_regular_transaction_count(overflow_count),
        Err("FINAL_CHAIN_REGULAR_TRANSACTION_COUNT_EXCEEDS_U32")
    );

    let request =
        request_with_transactions(Vec::new(), FINAL_CHAIN_EXECUTION_MODE_EXTERNAL_EVM_ALLOWED);
    let metadata = rustaxa_types::PbftBlockMetadata {
        author: H160::zero(),
        period: 1u64,
        timestamp: 2,
        extra_data: Vec::new(),
    };
    let block_number = FinalChainBlockNumber::new(metadata.period);
    let mut session = FinalChainExecutionSession::new_with_regular_transaction_count(
        request,
        metadata,
        block_number,
        overflow_count,
    );
    let step = final_chain_execution_session_next(&mut session);
    assert_eq!(step.action, FINAL_CHAIN_EXECUTION_ACTION_REJECT);
    assert_eq!(
        step.error_code,
        "FINAL_CHAIN_REGULAR_TRANSACTION_COUNT_EXCEEDS_U32"
    );
}

#[test]
fn combined_transaction_count_overflow_rejects_before_execute_action() {
    let request = request_with_transactions(
        vec![transaction(1, Some([9; 20]), vec![0xaa])],
        FINAL_CHAIN_EXECUTION_MODE_EXTERNAL_EVM_ALLOWED,
    );
    let metadata = rustaxa_types::PbftBlockMetadata {
        author: H160::zero(),
        period: 1u64,
        timestamp: 2,
        extra_data: Vec::new(),
    };
    let mut session = FinalChainExecutionSession::new(request, metadata);
    let provide_step = final_chain_execution_session_next(&mut session);
    assert_eq!(
        provide_step.action,
        FINAL_CHAIN_EXECUTION_ACTION_PROVIDE_SYSTEM_TRANSACTIONS
    );
    let report = FinalChainSystemTransactionReport {
        request_id: provide_step.system_transaction_request.request_id,
        period: provide_step.period,
        transactions: Vec::new(),
    };
    let rejected = final_chain_execution_session_report_system_transactions_with_count(
        &mut session,
        report,
        u32::MAX as usize,
    );
    assert_eq!(rejected.action, FINAL_CHAIN_EXECUTION_ACTION_REJECT);
    assert_ne!(
        rejected.action,
        FINAL_CHAIN_EXECUTION_ACTION_EXECUTE_EXTERNAL_EVM
    );
    assert_eq!(
        rejected.error_code,
        "FINAL_CHAIN_COMBINED_TRANSACTION_COUNT_EXCEEDS_U32"
    );
}

#[test]
fn native_supported_transactions_commit_in_rust() {
    let mut dpos_delegate_data = Vec::with_capacity(36);
    dpos_delegate_data.extend_from_slice(&[0x5c, 0x19, 0xa9, 0x5c]);
    dpos_delegate_data.extend_from_slice(&[0u8; 12]);
    dpos_delegate_data.extend_from_slice(&[7u8; 20]);

    let transactions = vec![
        transaction(1, Some([9; 20]), Vec::new()),
        transaction(2, Some(DPOS_CONTRACT_ADDRESS), dpos_delegate_data),
        transaction(3, Some(SLASHING_CONTRACT_ADDRESS), vec![4, 5, 6]),
    ];
    let mut session = create_final_chain_execution_session(valid_request(
        transactions,
        FINAL_CHAIN_EXECUTION_MODE_NATIVE_ONLY,
    ));

    let step = final_chain_execution_session_next(&mut session);

    assert_eq!(step.status, FINAL_CHAIN_EXECUTION_STATUS_READY);
    assert_eq!(step.action, FINAL_CHAIN_EXECUTION_ACTION_COMMIT_NATIVE);
    assert_eq!(step.period, 7.into());
    assert_eq!(step.external_evm_transaction_count, 0);
}

#[test]
fn native_only_rejects_external_evm_transactions() {
    let transactions = vec![transaction(1, Some([9; 20]), vec![0xaa])];
    let mut session = create_final_chain_execution_session(valid_request(
        transactions,
        FINAL_CHAIN_EXECUTION_MODE_NATIVE_ONLY,
    ));

    let step = final_chain_execution_session_next(&mut session);

    assert_eq!(step.status, FINAL_CHAIN_EXECUTION_STATUS_REJECTED);
    assert_eq!(step.action, FINAL_CHAIN_EXECUTION_ACTION_REJECT);
    assert_eq!(
        step.error_code,
        "FINAL_CHAIN_EXECUTION_REQUIRES_EXTERNAL_EVM"
    );
}

#[test]
fn external_evm_mode_transitions_even_an_empty_period_through_concrete_state() {
    let mut session = create_final_chain_execution_session(valid_request(
        Vec::new(),
        FINAL_CHAIN_EXECUTION_MODE_EXTERNAL_EVM_ALLOWED,
    ));

    let system_step = final_chain_execution_session_next(&mut session);
    assert_eq!(
        system_step.action,
        FINAL_CHAIN_EXECUTION_ACTION_PROVIDE_SYSTEM_TRANSACTIONS
    );
    assert_eq!(system_step.system_transaction_request.period, 7.into());

    let step = provide_system_transactions(&mut session, Vec::new());
    assert_eq!(
        step.status,
        FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM
    );
    assert_eq!(
        step.action,
        FINAL_CHAIN_EXECUTION_ACTION_EXECUTE_EXTERNAL_EVM
    );
    assert_eq!(step.evm_request.prior_state, test_prior_state());
    assert!(step.evm_request.transactions.is_empty());
}

#[test]
fn external_evm_mode_transitions_native_dpos_and_slashing_in_exact_order() {
    let transactions = vec![
        transaction(1, Some([9; 20]), Vec::new()),
        transaction(2, Some(DPOS_CONTRACT_ADDRESS), vec![1, 2, 3, 4]),
        transaction(3, Some(SLASHING_CONTRACT_ADDRESS), vec![5, 6, 7, 8]),
    ];
    let mut session = create_final_chain_execution_session(valid_request(
        transactions,
        FINAL_CHAIN_EXECUTION_MODE_EXTERNAL_EVM_ALLOWED,
    ));
    let step = provide_system_transactions(&mut session, Vec::new());

    assert_eq!(
        step.action,
        FINAL_CHAIN_EXECUTION_ACTION_EXECUTE_EXTERNAL_EVM
    );
    assert_eq!(step.evm_request.prior_state, test_prior_state());
    assert_eq!(
        step.evm_request
            .transactions
            .iter()
            .map(|transaction| transaction.kind)
            .collect::<Vec<_>>(),
        vec![
            FINAL_CHAIN_EXECUTION_TX_KIND_NATIVE_VALUE_TRANSFER,
            FINAL_CHAIN_EXECUTION_TX_KIND_DPOS_CONTRACT,
            FINAL_CHAIN_EXECUTION_TX_KIND_SLASHING_CONTRACT,
        ]
    );
    assert_eq!(step.external_evm_transaction_count, 0);
}

#[test]
fn external_evm_mode_builds_full_ordered_contract_call_request() {
    let transactions = vec![
        transaction(1, Some([9; 20]), Vec::new()),
        transaction(2, Some([8; 20]), vec![0xaa]),
        transaction(3, None, Vec::new()),
    ];
    let mut session = create_final_chain_execution_session(valid_request(
        transactions,
        FINAL_CHAIN_EXECUTION_MODE_EXTERNAL_EVM_ALLOWED,
    ));

    let system_step = final_chain_execution_session_next(&mut session);

    assert_eq!(
        system_step.status,
        FINAL_CHAIN_EXECUTION_STATUS_WAITING_SYSTEM_TRANSACTIONS
    );
    assert_eq!(
        system_step.action,
        FINAL_CHAIN_EXECUTION_ACTION_PROVIDE_SYSTEM_TRANSACTIONS
    );
    assert_eq!(system_step.system_transaction_request.period, 7.into());
    assert_eq!(
        system_step
            .system_transaction_request
            .regular_transaction_count,
        3
    );
    let step = provide_system_transactions(&mut session, vec![system_transaction_rlp(4)]);
    assert_eq!(
        step.status,
        FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM
    );
    assert_eq!(
        step.action,
        FINAL_CHAIN_EXECUTION_ACTION_EXECUTE_EXTERNAL_EVM
    );
    assert_eq!(step.period, 7.into());
    assert_eq!(step.evm_request.block_gas_limit.as_u64(), 1_000_000);
    assert_eq!(step.external_evm_transaction_count, 2);
    assert_eq!(step.evm_request.transactions.len(), 4);
    assert_eq!(step.evm_request.transactions[0].position.as_u32(), 0);
    assert_eq!(
        step.evm_request.transactions[0].kind,
        FINAL_CHAIN_EXECUTION_TX_KIND_NATIVE_VALUE_TRANSFER
    );
    assert_eq!(step.evm_request.transactions[1].position.as_u32(), 1);
    assert_eq!(
        step.evm_request.transactions[1].kind,
        FINAL_CHAIN_EXECUTION_TX_KIND_EXTERNAL_EVM_CALL
    );
    assert_eq!(step.evm_request.transactions[2].position.as_u32(), 2);
    assert_eq!(
        step.evm_request.transactions[2].kind,
        FINAL_CHAIN_EXECUTION_TX_KIND_EXTERNAL_EVM_CREATE
    );
    assert_eq!(step.evm_request.transactions[3].position.as_u32(), 3);
    assert_eq!(
        step.evm_request.transactions[3].kind,
        FINAL_CHAIN_EXECUTION_TX_KIND_SYSTEM
    );
    assert!(step.evm_request.transactions[3].is_system);
}
