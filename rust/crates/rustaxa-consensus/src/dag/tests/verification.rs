//! Checks DPoS, VDF authorization, gas and malformed inputs.

use super::*;

#[test]
fn verify_vdf_prepare_rejects_when_vrf_key_is_missing() {
    let result = prepare_dag_verify_vdf(DagVerifyVdfPrepareInput {
        vrf_key_found: false,
        eligible_vote_count: 12,
        vdf_max_vote_count: 42,
    });

    assert!(!result.continue_validation);
    assert_eq!(
        result.reject_code,
        DAG_VERIFY_REJECT_FAILED_VDF_VERIFICATION
    );
    assert_eq!(result.reason_code, DAG_VERIFY_REASON_MISSING_VRF_KEY);
}

#[test]
fn verify_vdf_prepare_uses_supplied_max_vote_count() {
    let result = prepare_dag_verify_vdf(DagVerifyVdfPrepareInput {
        vrf_key_found: true,
        eligible_vote_count: 12,
        vdf_max_vote_count: 42,
    });

    assert!(result.continue_validation);
    assert_eq!(result.reject_code, 0);
    assert_eq!(result.reason_code, DAG_VERIFY_REASON_CONTINUE);
    assert_eq!(result.vote_count, 12);
    assert_eq!(result.max_vote_count, 42);
}

#[test]
fn verify_authorization_rejects_when_vdf_is_invalid() {
    let result = validate_dag_verify_authorization(DagVerifyAuthorizationInput {
        vdf_valid: false,
        dpos_snapshot_available: true,
        dpos_eligible: true,
    });

    assert!(!result.continue_validation);
    assert_eq!(
        result.reject_code,
        DAG_VERIFY_REJECT_FAILED_VDF_VERIFICATION
    );
    assert_eq!(result.reason_code, DAG_VERIFY_REASON_INVALID_VDF);
}

#[test]
fn verify_authorization_rejects_future_snapshot_before_not_eligible() {
    let result = validate_dag_verify_authorization(DagVerifyAuthorizationInput {
        vdf_valid: true,
        dpos_snapshot_available: false,
        dpos_eligible: false,
    });

    assert!(!result.continue_validation);
    assert_eq!(result.reject_code, DAG_VERIFY_REJECT_FUTURE_BLOCK);
    assert_eq!(result.reason_code, DAG_VERIFY_REASON_FUTURE_DPOS_SNAPSHOT);
}

#[test]
fn verify_authorization_rejects_not_eligible() {
    let result = validate_dag_verify_authorization(DagVerifyAuthorizationInput {
        vdf_valid: true,
        dpos_snapshot_available: true,
        dpos_eligible: false,
    });

    assert!(!result.continue_validation);
    assert_eq!(result.reject_code, DAG_VERIFY_REJECT_NOT_ELIGIBLE);
    assert_eq!(result.reason_code, DAG_VERIFY_REASON_NOT_ELIGIBLE);
}

#[test]
fn verify_authorization_continues_when_all_checks_pass() {
    let result = validate_dag_verify_authorization(DagVerifyAuthorizationInput {
        vdf_valid: true,
        dpos_snapshot_available: true,
        dpos_eligible: true,
    });

    assert!(result.continue_validation);
    assert_eq!(result.reject_code, 0);
    assert_eq!(result.reason_code, DAG_VERIFY_REASON_CONTINUE);
}

#[test]
fn verify_vdf_dpos_rejects_missing_vrf_before_other_facts() {
    let result = decide_dag_verify_vdf_dpos_authorization(DagVerifyVdfDposFacts {
        vrf_key_found: false,
        sender_eligible_vote_count: 12,
        vdf_sortition_max_vote_count: 42,
        vdf_status: DAG_VERIFY_VDF_STATUS_INVALID,
        dpos_status: DAG_VERIFY_DPOS_STATUS_SNAPSHOT_UNAVAILABLE,
    });

    assert!(!result.continue_validation);
    assert_eq!(
        result.reject_code,
        DAG_VERIFY_REJECT_FAILED_VDF_VERIFICATION
    );
    assert_eq!(result.reason_code, DAG_VERIFY_REASON_MISSING_VRF_KEY);
    assert_eq!(result.vote_count, 12);
    assert_eq!(result.max_vote_count, 42);
}

#[test]
fn verify_vdf_dpos_rejects_invalid_vdf_before_dpos_facts() {
    let result = decide_dag_verify_vdf_dpos_authorization(DagVerifyVdfDposFacts {
        vrf_key_found: true,
        sender_eligible_vote_count: 12,
        vdf_sortition_max_vote_count: 42,
        vdf_status: DAG_VERIFY_VDF_STATUS_INVALID,
        dpos_status: DAG_VERIFY_DPOS_STATUS_SNAPSHOT_UNAVAILABLE,
    });

    assert!(!result.continue_validation);
    assert_eq!(
        result.reject_code,
        DAG_VERIFY_REJECT_FAILED_VDF_VERIFICATION
    );
    assert_eq!(result.reason_code, DAG_VERIFY_REASON_INVALID_VDF);
}

#[test]
fn verify_vdf_dpos_rejects_future_snapshot_before_not_eligible() {
    let result = decide_dag_verify_vdf_dpos_authorization(DagVerifyVdfDposFacts {
        vrf_key_found: true,
        sender_eligible_vote_count: 12,
        vdf_sortition_max_vote_count: 42,
        vdf_status: DAG_VERIFY_VDF_STATUS_NOT_CHECKED,
        dpos_status: DAG_VERIFY_DPOS_STATUS_SNAPSHOT_UNAVAILABLE,
    });

    assert!(!result.continue_validation);
    assert_eq!(result.reject_code, DAG_VERIFY_REJECT_FUTURE_BLOCK);
    assert_eq!(result.reason_code, DAG_VERIFY_REASON_FUTURE_DPOS_SNAPSHOT);
}

#[test]
fn verify_vdf_dpos_continues_with_supplied_vote_counts() {
    let result = decide_dag_verify_vdf_dpos_authorization(DagVerifyVdfDposFacts {
        vrf_key_found: true,
        sender_eligible_vote_count: 12,
        vdf_sortition_max_vote_count: 42,
        vdf_status: DAG_VERIFY_VDF_STATUS_VALID,
        dpos_status: DAG_VERIFY_DPOS_STATUS_ELIGIBLE,
    });

    assert!(result.continue_validation);
    assert_eq!(result.reject_code, 0);
    assert_eq!(result.reason_code, DAG_VERIFY_REASON_CONTINUE);
    assert_eq!(result.vote_count, 12);
    assert_eq!(result.max_vote_count, 42);
}

#[test]
fn verify_gas_rejects_block_over_dag_limit() {
    let result = validate_dag_verify_gas(DagVerifyGasInput {
        block_gas_estimation: 101,
        estimated_transactions_weight: 101,
        dag_gas_limit: 100,
        pbft_gas_limit: 500,
        tip_gas_estimations: vec![],
    });

    assert!(!result.continue_validation);
    assert_eq!(result.reject_code, DAG_VERIFY_REJECT_BLOCK_TOO_BIG);
}

#[test]
fn verify_gas_rejects_weight_mismatch() {
    let result = validate_dag_verify_gas(DagVerifyGasInput {
        block_gas_estimation: 90,
        estimated_transactions_weight: 91,
        dag_gas_limit: 100,
        pbft_gas_limit: 500,
        tip_gas_estimations: vec![],
    });

    assert!(!result.continue_validation);
    assert_eq!(
        result.reject_code,
        DAG_VERIFY_REJECT_INCORRECT_TRANSACTIONS_ESTIMATION
    );
}

#[test]
fn verify_gas_rejects_missing_tip_when_pbft_aggregation_is_needed() {
    let result = validate_dag_verify_gas(DagVerifyGasInput {
        block_gas_estimation: 90,
        estimated_transactions_weight: 90,
        dag_gas_limit: 100,
        pbft_gas_limit: 200,
        tip_gas_estimations: vec![
            DagTipGas {
                found: true,
                gas_estimation: 70,
            },
            DagTipGas {
                found: false,
                gas_estimation: 0,
            },
        ],
    });

    assert!(!result.continue_validation);
    assert_eq!(result.reject_code, DAG_VERIFY_REJECT_MISSING_TIP);
}

#[test]
fn verify_gas_rejects_tips_over_pbft_limit() {
    let result = validate_dag_verify_gas(DagVerifyGasInput {
        block_gas_estimation: 90,
        estimated_transactions_weight: 90,
        dag_gas_limit: 100,
        pbft_gas_limit: 200,
        tip_gas_estimations: vec![
            DagTipGas {
                found: true,
                gas_estimation: 70,
            },
            DagTipGas {
                found: true,
                gas_estimation: 50,
            },
        ],
    });

    assert!(!result.continue_validation);
    assert_eq!(result.reject_code, DAG_VERIFY_REJECT_BLOCK_TOO_BIG);
}

#[test]
fn verify_gas_continues_when_all_checks_pass() {
    let result = validate_dag_verify_gas(DagVerifyGasInput {
        block_gas_estimation: 90,
        estimated_transactions_weight: 90,
        dag_gas_limit: 100,
        pbft_gas_limit: 300,
        tip_gas_estimations: vec![
            DagTipGas {
                found: true,
                gas_estimation: 80,
            },
            DagTipGas {
                found: true,
                gas_estimation: 70,
            },
        ],
    });

    assert!(result.continue_validation);
    assert_eq!(result.reject_code, 0);
}
