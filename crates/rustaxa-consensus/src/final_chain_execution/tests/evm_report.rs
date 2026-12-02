//! Checks exact execution coverage, identity, gas, and roots.

use super::*;

#[test]
fn evm_report_must_cover_full_ordered_transaction_request() {
    let transactions = vec![
        transaction(1, Some([9; 20]), Vec::new()),
        transaction(2, Some([8; 20]), vec![0xaa]),
    ];
    let mut session = create_final_chain_execution_session(valid_request(
        transactions,
        FINAL_CHAIN_EXECUTION_MODE_EXTERNAL_EVM_ALLOWED,
    ));
    let step = provide_system_transactions(&mut session, Vec::new());
    let tx = step.evm_request.transactions[1].clone();
    let report = FinalChainEvmExecutionReport {
        request_id: step.evm_request.request_id,
        state_api_epoch: step.evm_request.state_api_epoch,
        status: FINAL_CHAIN_EVM_REPORT_STATUS_SUCCESS,
        prior_state: step.evm_request.prior_state,
        concrete_marker_rlp: step.evm_request.concrete_marker_rlp.clone(),
        concrete_plan_hash: step.evm_request.concrete_plan_hash,
        transactions_hash: step.evm_request.transactions_hash,
        rewards_hash: step.evm_request.rewards_hash,
        post_transaction_state_root: [0x11; 32],
        cumulative_gas_used: 1.into(),
        results: vec![evm_result(&tx, 1, 1, 1, vec![0xc0])],
    };

    let rejected = final_chain_execution_session_report_evm(&mut session, report);

    assert_eq!(rejected.status, FINAL_CHAIN_EXECUTION_STATUS_REJECTED);
    assert_eq!(
        rejected.error_code,
        "FINAL_CHAIN_EVM_REPORT_RESULT_COUNT_MISMATCH"
    );
}

#[test]
fn evm_report_identity_mismatch_is_rejected() {
    let transactions = vec![transaction(2, Some([8; 20]), vec![0xaa])];
    let mut session = create_final_chain_execution_session(valid_request(
        transactions,
        FINAL_CHAIN_EXECUTION_MODE_EXTERNAL_EVM_ALLOWED,
    ));
    let step = provide_system_transactions(&mut session, Vec::new());
    let mut mismatched_result = evm_result(&step.evm_request.transactions[0], 1, 1, 1, vec![0xc0]);
    mismatched_result.hash = [0xff; 32];
    let mut report = FinalChainEvmExecutionReport {
        request_id: step.evm_request.request_id,
        status: FINAL_CHAIN_EVM_REPORT_STATUS_SUCCESS,
        prior_state: step.evm_request.prior_state,
        post_transaction_state_root: [0x11; 32],
        cumulative_gas_used: 1.into(),
        results: vec![mismatched_result],
        ..concrete_evm_report_identity(&step.evm_request)
    };

    let rejected = final_chain_execution_session_report_evm(&mut session, report.clone());
    assert_eq!(rejected.status, FINAL_CHAIN_EXECUTION_STATUS_REJECTED);
    assert_eq!(
        rejected.error_code,
        "FINAL_CHAIN_EVM_REPORT_TRANSACTION_MISMATCH"
    );

    report.request_id = [0xee; 32];
    let rejected = final_chain_execution_session_report_evm(&mut session, report);
    assert_eq!(rejected.status, FINAL_CHAIN_EXECUTION_STATUS_REJECTED);
}

#[test]
fn successful_evm_report_requests_rewards_boundary() {
    let transactions = vec![transaction(2, Some([8; 20]), vec![0xaa])];
    let mut session = create_final_chain_execution_session(valid_request(
        transactions,
        FINAL_CHAIN_EXECUTION_MODE_EXTERNAL_EVM_ALLOWED,
    ));
    let step = provide_system_transactions(&mut session, Vec::new());
    let tx = step.evm_request.transactions[0].clone();
    let report = FinalChainEvmExecutionReport {
        request_id: step.evm_request.request_id,
        status: FINAL_CHAIN_EVM_REPORT_STATUS_SUCCESS,
        prior_state: step.evm_request.prior_state,
        post_transaction_state_root: [0x11; 32],
        cumulative_gas_used: 1.into(),
        results: vec![evm_result_with_encoded_receipt(&tx, 1, 1, 1)],
        ..concrete_evm_report_identity(&step.evm_request)
    };

    let rewards = final_chain_execution_session_report_evm(&mut session, report);

    assert_eq!(
        rewards.status,
        FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM_REWARDS
    );
    assert_eq!(
        rewards.action,
        FINAL_CHAIN_EXECUTION_ACTION_DISTRIBUTE_EXTERNAL_EVM_REWARDS
    );
    assert_eq!(
        rewards.evm_rewards_request.request_id,
        step.evm_request.request_id
    );
    assert_eq!(rewards.evm_rewards_request.period, 7.into());
    assert_eq!(rewards.evm_rewards_request.block_gas_used.as_u64(), 1);
    assert_eq!(
        rewards
            .evm_rewards_request
            .transaction_gas_used
            .iter()
            .map(|gas| gas.as_u64())
            .collect::<Vec<_>>(),
        vec![1]
    );
    assert_eq!(rewards.evm_rewards_request.transaction_fees, vec![vec![0]]);
    assert_eq!(
        rewards.evm_rewards_request.prior_state,
        step.evm_request.prior_state
    );
    assert_eq!(
        rewards.evm_rewards_request.post_transaction_state_root,
        [0x11; 32]
    );
}

#[test]
fn evm_report_requires_exact_prior_and_post_transaction_roots() {
    for expected_error in [
        "FINAL_CHAIN_EVM_REPORT_PRIOR_STATE_MISMATCH",
        "FINAL_CHAIN_EVM_REPORT_POST_TRANSACTION_ROOT_MISSING",
    ] {
        let transactions = vec![transaction(2, Some([8; 20]), vec![0xaa])];
        let mut session = create_final_chain_execution_session(valid_request(
            transactions,
            FINAL_CHAIN_EXECUTION_MODE_EXTERNAL_EVM_ALLOWED,
        ));
        let step = provide_system_transactions(&mut session, Vec::new());
        let tx = step.evm_request.transactions[0].clone();
        let mut report = FinalChainEvmExecutionReport {
            request_id: step.evm_request.request_id,
            status: FINAL_CHAIN_EVM_REPORT_STATUS_SUCCESS,
            prior_state: step.evm_request.prior_state,
            post_transaction_state_root: [0x11; 32],
            cumulative_gas_used: 1.into(),
            results: vec![evm_result_with_encoded_receipt(&tx, 1, 1, 1)],
            ..concrete_evm_report_identity(&step.evm_request)
        };
        if expected_error.ends_with("PRIOR_STATE_MISMATCH") {
            report.prior_state.state_root[0] ^= 0xff;
        } else {
            report.post_transaction_state_root = [0; 32];
        }

        let rejected = final_chain_execution_session_report_evm(&mut session, report);
        assert_eq!(rejected.status, FINAL_CHAIN_EXECUTION_STATUS_REJECTED);
        assert_eq!(rejected.error_code, expected_error);
    }
}

#[test]
fn evm_report_rejects_bad_cumulative_gas() {
    let transactions = vec![transaction(2, Some([8; 20]), vec![0xaa])];
    let mut session = create_final_chain_execution_session(valid_request(
        transactions,
        FINAL_CHAIN_EXECUTION_MODE_EXTERNAL_EVM_ALLOWED,
    ));
    let step = provide_system_transactions(&mut session, Vec::new());
    let tx = step.evm_request.transactions[0].clone();
    let report = FinalChainEvmExecutionReport {
        request_id: step.evm_request.request_id,
        status: FINAL_CHAIN_EVM_REPORT_STATUS_SUCCESS,
        prior_state: step.evm_request.prior_state,
        post_transaction_state_root: [0x11; 32],
        cumulative_gas_used: 2.into(),
        results: vec![evm_result(&tx, 1, 1, 2, vec![0xc0])],
        ..concrete_evm_report_identity(&step.evm_request)
    };

    let rejected = final_chain_execution_session_report_evm(&mut session, report);

    assert_eq!(rejected.status, FINAL_CHAIN_EXECUTION_STATUS_REJECTED);
    assert_eq!(
        rejected.error_code,
        "FINAL_CHAIN_EVM_REPORT_CUMULATIVE_GAS_MISMATCH"
    );
}

#[test]
fn evm_report_rejects_invalid_transaction_status() {
    let transactions = vec![transaction(2, Some([8; 20]), vec![0xaa])];
    let mut session = create_final_chain_execution_session(valid_request(
        transactions,
        FINAL_CHAIN_EXECUTION_MODE_EXTERNAL_EVM_ALLOWED,
    ));
    let step = provide_system_transactions(&mut session, Vec::new());
    let tx = step.evm_request.transactions[0].clone();
    let report = FinalChainEvmExecutionReport {
        request_id: step.evm_request.request_id,
        status: FINAL_CHAIN_EVM_REPORT_STATUS_SUCCESS,
        prior_state: step.evm_request.prior_state,
        post_transaction_state_root: [0x11; 32],
        cumulative_gas_used: 1.into(),
        results: vec![evm_result(&tx, 2, 1, 1, vec![0xc0])],
        ..concrete_evm_report_identity(&step.evm_request)
    };

    let rejected = final_chain_execution_session_report_evm(&mut session, report);

    assert_eq!(rejected.status, FINAL_CHAIN_EXECUTION_STATUS_REJECTED);
    assert_eq!(
        rejected.error_code,
        "FINAL_CHAIN_EVM_REPORT_TRANSACTION_STATUS_INVALID"
    );
}
