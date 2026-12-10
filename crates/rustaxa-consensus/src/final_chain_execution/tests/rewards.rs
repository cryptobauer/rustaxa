//! Checks exact reward input and the nonmutating external commit plan.

use super::*;

#[test]
fn external_evm_rewards_plan_rejects_cross_session_identity() {
    let transactions = vec![transaction(2, Some([8; 20]), vec![0xaa])];
    let mut session = create_final_chain_execution_session(valid_request(
        transactions,
        FINAL_CHAIN_EXECUTION_MODE_EXTERNAL_EVM_ALLOWED,
    ));
    let step = provide_system_transactions(&mut session, Vec::new());
    let tx = step.evm_request.transactions[0].clone();
    let _ = final_chain_execution_session_report_evm(
        &mut session,
        FinalChainEvmExecutionReport {
            request_id: step.evm_request.request_id,
            status: FINAL_CHAIN_EVM_REPORT_STATUS_SUCCESS,
            prior_state: step.evm_request.prior_state,
            post_transaction_state_root: [0x11; 32],
            cumulative_gas_used: 1.into(),
            results: vec![evm_result_with_encoded_receipt(&tx, 1, 1, 1)],
            ..concrete_evm_report_identity(&step.evm_request)
        },
    );
    session.prepared_rewards_stats_plan = Some(FinalChainPreparedExternalEvmRewardsStatsPlan {
        request_id: [0xff; 32],
        period: step.evm_request.period,
        expected_prior_head: step
            .evm_request
            .period
            .checked_sub_distance(1)
            .expect("final-chain rewards period has no prior head"),
        expected_runtime_generation: 0,
        distribution_stats: Vec::new(),
        storage_update: FinalChainExternalEvmRewardsStatsUpdate::default(),
    });

    assert_eq!(
        session_external_evm_rewards_stats_plan(&session)
            .unwrap_err()
            .to_string(),
        "FINAL_CHAIN_EVM_REWARDS_STATS_SESSION_MISMATCH"
    );
}

#[test]
fn external_evm_rewards_report_builds_non_mutating_commit_plan() {
    let transactions = vec![
        transaction(1, Some([9; 20]), Vec::new()),
        transaction(2, Some([8; 20]), vec![0xaa]),
    ];
    let mut session = create_final_chain_execution_session(valid_request(
        transactions.clone(),
        FINAL_CHAIN_EXECUTION_MODE_EXTERNAL_EVM_ALLOWED,
    ));
    let step = provide_system_transactions(&mut session, Vec::new());
    let first = evm_result_with_encoded_receipt(&step.evm_request.transactions[0], 1, 2, 2);
    let second = evm_result_with_encoded_receipt(&step.evm_request.transactions[1], 1, 3, 5);
    let evm_report = FinalChainEvmExecutionReport {
        request_id: step.evm_request.request_id,
        status: FINAL_CHAIN_EVM_REPORT_STATUS_SUCCESS,
        prior_state: step.evm_request.prior_state,
        post_transaction_state_root: [0x10; 32],
        cumulative_gas_used: 5.into(),
        results: vec![first.clone(), second.clone()],
        ..concrete_evm_report_identity(&step.evm_request)
    };
    let concrete_projection_rlp = concrete_projection_for_report(
        &step.evm_request,
        &evm_report,
        &evm_report.results,
        [0x22; 32],
    );
    let rewards = final_chain_execution_session_report_evm(&mut session, evm_report);
    assert_eq!(
        rewards.action,
        FINAL_CHAIN_EXECUTION_ACTION_DISTRIBUTE_EXTERNAL_EVM_REWARDS
    );

    let report = FinalChainEvmRewardsReport {
        request_id: step.evm_request.request_id,
        state_api_epoch: step.evm_request.state_api_epoch,
        period: 7.into(),
        status: FINAL_CHAIN_EVM_REWARDS_REPORT_STATUS_SUCCESS,
        prior_state: step.evm_request.prior_state,
        post_transaction_state_root: [0x10; 32],
        post_rewards_state_root: [0x22; 32],
        concrete_marker_rlp: step.evm_request.concrete_marker_rlp.clone(),
        concrete_plan_hash: step.evm_request.concrete_plan_hash,
        transactions_hash: step.evm_request.transactions_hash,
        rewards_hash: step.evm_request.rewards_hash,
        concrete_projection_hash: concrete_state_bytes_digest(&concrete_projection_rlp),
        concrete_projection_rlp,
        concrete_provenance_rlp: Vec::new(),
        total_reward: vec![0x33],
    };
    let mut malformed_projection = RlpStream::new_list(13);
    malformed_projection.append(&2_u8);
    for _ in 1..13 {
        malformed_projection.append_empty_data();
    }
    let malformed_projection = malformed_projection.out().to_vec();
    let mut rejected_session = session.clone();
    let rejected = final_chain_execution_session_plan_external_evm_commit(
        &mut rejected_session,
        FinalChainEvmRewardsReport {
            concrete_projection_hash: concrete_state_bytes_digest(&malformed_projection),
            concrete_projection_rlp: malformed_projection,
            ..report.clone()
        },
    );
    assert_eq!(
        rejected.error_code,
        "FINAL_CHAIN_EVM_CONCRETE_RESULT_MISMATCH: FINAL_CHAIN_CONCRETE_RESULT_PROJECTION_INVALID: unsupported concrete projection version 2"
    );
    assert_eq!(
        rejected_session.status,
        FINAL_CHAIN_EXECUTION_STATUS_REJECTED
    );
    assert!(rejected_session.external_evm_commit_plan.is_none());
    let plan = final_chain_execution_session_plan_external_evm_commit(&mut session, report);

    assert!(plan.error_code.is_empty());
    assert_eq!(plan.period, 7.into());
    assert_eq!(plan.request_id, step.evm_request.request_id);
    assert_eq!(plan.prior_state, test_prior_state());
    assert_eq!(plan.post_transaction_state_root, [0x10; 32]);
    assert_eq!(plan.post_rewards_state_root, [0x22; 32]);
    assert_eq!(plan.total_reward, vec![0x33]);
    assert_eq!(plan.gas_used.as_u64(), 5);
    assert_eq!(plan.executed_dag_blocks, 0);
    assert_eq!(plan.executed_transactions, 2);
    assert_eq!(
        plan.transactions_root,
        <[u8; 32]>::from(ordered_root(
            transactions.iter().map(|tx| tx.rlp.as_slice())
        ))
    );
    assert_eq!(
        plan.receipts_root,
        <[u8; 32]>::from(ordered_root(
            [first.receipt_rlp.as_slice(), second.receipt_rlp.as_slice()].into_iter()
        ))
    );
    assert_eq!(
        plan.encoded_receipts,
        vec![first.receipt_rlp, second.receipt_rlp]
    );
    assert_eq!(
        plan.receipts_rlp,
        encode_receipts_rlp(&plan.encoded_receipts)
    );
    assert_eq!(plan.header_log_bloom.as_ref().len(), 256);
    assert_eq!(plan.indexed_log_bloom.as_ref().len(), 256);
    assert!(!plan.header_log_bloom.as_ref().iter().all(|byte| *byte == 0));
    assert_eq!(
        session.status,
        FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM_PUBLICATION
    );
    assert!(session.error_code.is_empty());
}

#[test]
fn arbitrary_evm_projection_result_must_match_host_report_before_header_planning() {
    let mut session = create_final_chain_execution_session(valid_request(
        vec![transaction(2, Some([8; 20]), vec![0xaa])],
        FINAL_CHAIN_EXECUTION_MODE_EXTERNAL_EVM_ALLOWED,
    ));
    let step = provide_system_transactions(&mut session, Vec::new());
    assert_eq!(
        step.evm_request.transactions[0].kind,
        FINAL_CHAIN_EXECUTION_TX_KIND_EXTERNAL_EVM_CALL
    );
    let host_result = evm_result_with_encoded_receipt(&step.evm_request.transactions[0], 1, 3, 3);
    let evm_report = FinalChainEvmExecutionReport {
        request_id: step.evm_request.request_id,
        status: FINAL_CHAIN_EVM_REPORT_STATUS_SUCCESS,
        prior_state: step.evm_request.prior_state,
        post_transaction_state_root: [0x10; 32],
        cumulative_gas_used: 3.into(),
        results: vec![host_result.clone()],
        ..concrete_evm_report_identity(&step.evm_request)
    };
    let mut projected_result = host_result;
    projected_result.output = vec![0xde, 0xad];
    let concrete_projection_rlp = concrete_projection_for_report(
        &step.evm_request,
        &evm_report,
        &[projected_result],
        [0x22; 32],
    );
    let rewards = final_chain_execution_session_report_evm(&mut session, evm_report);
    assert_eq!(
        rewards.action,
        FINAL_CHAIN_EXECUTION_ACTION_DISTRIBUTE_EXTERNAL_EVM_REWARDS
    );

    let plan = final_chain_execution_session_plan_external_evm_commit(
        &mut session,
        FinalChainEvmRewardsReport {
            request_id: step.evm_request.request_id,
            state_api_epoch: step.evm_request.state_api_epoch,
            period: step.evm_request.period,
            status: FINAL_CHAIN_EVM_REWARDS_REPORT_STATUS_SUCCESS,
            prior_state: step.evm_request.prior_state,
            post_transaction_state_root: [0x10; 32],
            post_rewards_state_root: [0x22; 32],
            concrete_marker_rlp: step.evm_request.concrete_marker_rlp.clone(),
            concrete_plan_hash: step.evm_request.concrete_plan_hash,
            transactions_hash: step.evm_request.transactions_hash,
            rewards_hash: step.evm_request.rewards_hash,
            concrete_projection_hash: concrete_state_bytes_digest(&concrete_projection_rlp),
            concrete_projection_rlp,
            concrete_provenance_rlp: Vec::new(),
            total_reward: Vec::new(),
        },
    );

    assert_eq!(session.status, FINAL_CHAIN_EXECUTION_STATUS_REJECTED);
    assert!(
        plan.error_code
            .contains("FINAL_CHAIN_CONCRETE_EXECUTION_RESULT_OUTPUT_MISMATCH"),
        "{}",
        plan.error_code
    );
    assert!(session.external_evm_commit_plan.is_none());
}
