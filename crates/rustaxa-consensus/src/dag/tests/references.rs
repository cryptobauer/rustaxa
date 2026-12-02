//! Checks reference, period, expiry and transaction availability rules.

use super::*;

#[test]
fn pivot_tips_validation_reports_missing_references_and_expected_level() {
    let result = validate_pivot_tips_metadata(
        11,
        DagReferenceMetadata {
            hash: h(100),
            found: false,
            level: 0,
        },
        &[
            DagReferenceMetadata {
                hash: h(101),
                found: true,
                level: 4,
            },
            DagReferenceMetadata {
                hash: h(102),
                found: false,
                level: 0,
            },
            DagReferenceMetadata {
                hash: h(103),
                found: true,
                level: 9,
            },
        ],
    );

    assert!(!result.ok);
    assert_eq!(result.expected_level, 10);
    assert!(!result.level_matches);
    assert_eq!(result.missing_references, vec![h(100), h(102)]);
}

#[test]
fn pivot_tips_validation_succeeds_when_level_matches_and_no_missing() {
    let result = validate_pivot_tips_metadata(
        8,
        DagReferenceMetadata {
            hash: h(200),
            found: true,
            level: 5,
        },
        &[
            DagReferenceMetadata {
                hash: h(201),
                found: true,
                level: 7,
            },
            DagReferenceMetadata {
                hash: h(202),
                found: true,
                level: 6,
            },
        ],
    );

    assert!(result.ok);
    assert_eq!(result.expected_level, 8);
    assert!(result.level_matches);
    assert!(result.missing_references.is_empty());
}

#[test]
fn pivot_tips_validation_wraps_level_like_cpp_unsigned_arithmetic() {
    let result = validate_pivot_tips_metadata(
        0,
        DagReferenceMetadata {
            hash: h(300),
            found: true,
            level: u64::MAX,
        },
        &[],
    );

    assert!(result.ok);
    assert_eq!(result.expected_level, 0);
    assert!(result.level_matches);
    assert!(result.missing_references.is_empty());
}

#[test]
fn verify_precheck_rejects_tip_count_over_limit() {
    let result = validate_dag_verify_precheck(DagVerifyPrecheckInput {
        block_level: 10,
        pivot: h(1),
        tips: (2..=(DAG_BLOCK_MAX_TIPS as u64 + 2)).map(h).collect(),
        proposal_period_found: true,
        proposal_period: 7,
        dag_expiry_level: 0,
    });

    assert!(!result.continue_validation);
    assert_eq!(
        result.reject_code,
        DAG_VERIFY_REJECT_FAILED_TIPS_VERIFICATION
    );
}

#[test]
fn verify_precheck_rejects_duplicate_pivot_or_tip_reference() {
    let duplicate_pivot = validate_dag_verify_precheck(DagVerifyPrecheckInput {
        block_level: 10,
        pivot: h(1),
        tips: vec![h(2), h(1)],
        proposal_period_found: true,
        proposal_period: 7,
        dag_expiry_level: 0,
    });
    let duplicate_tip = validate_dag_verify_precheck(DagVerifyPrecheckInput {
        block_level: 10,
        pivot: h(1),
        tips: vec![h(2), h(2)],
        proposal_period_found: true,
        proposal_period: 7,
        dag_expiry_level: 0,
    });

    assert_eq!(
        duplicate_pivot.reject_code,
        DAG_VERIFY_REJECT_FAILED_TIPS_VERIFICATION
    );
    assert_eq!(
        duplicate_tip.reject_code,
        DAG_VERIFY_REJECT_FAILED_TIPS_VERIFICATION
    );
}

#[test]
fn verify_precheck_rejects_missing_proposal_period_before_expiry() {
    let result = validate_dag_verify_precheck(DagVerifyPrecheckInput {
        block_level: 1,
        pivot: h(1),
        tips: vec![],
        proposal_period_found: false,
        proposal_period: 0,
        dag_expiry_level: 2,
    });

    assert!(!result.continue_validation);
    assert_eq!(result.reject_code, DAG_VERIFY_REJECT_AHEAD_BLOCK);
}

#[test]
fn verify_precheck_rejects_expired_block() {
    let result = validate_dag_verify_precheck(DagVerifyPrecheckInput {
        block_level: 4,
        pivot: h(1),
        tips: vec![],
        proposal_period_found: true,
        proposal_period: 7,
        dag_expiry_level: 5,
    });

    assert!(!result.continue_validation);
    assert_eq!(result.reject_code, DAG_VERIFY_REJECT_EXPIRED_BLOCK);
}

#[test]
fn verify_precheck_continues_for_remaining_validation() {
    let result = validate_dag_verify_precheck(DagVerifyPrecheckInput {
        block_level: 5,
        pivot: h(1),
        tips: vec![h(2), h(3)],
        proposal_period_found: true,
        proposal_period: 7,
        dag_expiry_level: 5,
    });

    assert!(result.continue_validation);
    assert_eq!(result.reject_code, 0);
    assert_eq!(result.proposal_period, 7);
}

#[test]
fn verify_transaction_availability_rejects_missing_transactions() {
    let result =
        validate_dag_verify_transaction_availability(DagVerifyTransactionAvailabilityInput {
            expected_transactions: 3,
            resolved_transactions: 2,
        });

    assert!(!result.continue_validation);
    assert_eq!(result.reject_code, DAG_VERIFY_REJECT_MISSING_TRANSACTION);
}

#[test]
fn verify_transaction_availability_continues_when_all_transactions_are_present() {
    let result =
        validate_dag_verify_transaction_availability(DagVerifyTransactionAvailabilityInput {
            expected_transactions: 3,
            resolved_transactions: 3,
        });

    assert!(result.continue_validation);
    assert_eq!(result.reject_code, 0);
}

#[test]
fn verify_transaction_query_plan_preserves_missing_block_order() {
    let plan = plan_dag_verify_transaction_query(&[h(1), h(2), h(3), h(1), h(2)], &[h(2), h(9)]);

    assert_eq!(plan.query_hashes, vec![h(1), h(3)]);
}

#[test]
fn non_finalized_transaction_query_plan_deduplicates_first_seen_order() {
    let plan = plan_non_finalized_transaction_query(&[vec![h(1), h(2), h(1)], vec![h(3), h(2)]]);

    assert_eq!(plan.query_hashes, vec![h(1), h(2), h(3)]);
}
