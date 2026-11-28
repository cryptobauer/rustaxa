//! Checks pillar preflight decisions and rejected reports.

use super::*;

#[test]
fn pillar_preflight_requests_finalize_before_intent_bytes_are_built() {
    let plan = plan_pbft_finalization_pillar_preflight(PbftFinalizationPillarPreflightFact {
        pbft_block_hash: hash(99),
        block_period: 10,
        block_in_chain: false,
        pillar_finalization_required: true,
        has_pillar_block_hash: true,
        pillar_block_hash: hash(55),
        pillar_block_finalized: false,
    });

    assert!(plan.accepted);
    assert!(plan.finalize_pillar_block);
    assert_eq!(
        plan.action,
        PbftFinalizationPillarPreflightAction::FinalizePillarBlock
    );

    let accepted = report_pbft_finalization_pillar_preflight(
        &plan,
        PbftFinalizationPillarPreflightReport {
            action: PbftFinalizationPillarPreflightAction::FinalizePillarBlock,
            success: true,
            status: 0,
            error_code: String::new(),
            block_period: 10,
            pbft_block_hash: hash(99),
            pillar_block_hash: hash(55),
            pillar_vote_count: 2,
        },
    );
    assert!(accepted.accepted);
    assert_eq!(
        accepted.status,
        PbftFinalizationPillarPreflightStatus::Accepted
    );
}

#[test]
fn pillar_preflight_rejects_missing_hash_and_failed_report() {
    let missing = plan_pbft_finalization_pillar_preflight(PbftFinalizationPillarPreflightFact {
        pbft_block_hash: hash(99),
        block_period: 10,
        block_in_chain: false,
        pillar_finalization_required: true,
        has_pillar_block_hash: false,
        pillar_block_hash: H256::zero(),
        pillar_block_finalized: false,
    });
    assert!(!missing.accepted);
    assert_eq!(
        missing.status,
        PbftFinalizationPillarPreflightStatus::MissingPillarBlockHash
    );

    let plan = plan_pbft_finalization_pillar_preflight(PbftFinalizationPillarPreflightFact {
        pbft_block_hash: hash(99),
        block_period: 10,
        block_in_chain: false,
        pillar_finalization_required: true,
        has_pillar_block_hash: true,
        pillar_block_hash: hash(55),
        pillar_block_finalized: false,
    });
    let failed = report_pbft_finalization_pillar_preflight(
        &plan,
        PbftFinalizationPillarPreflightReport {
            action: PbftFinalizationPillarPreflightAction::FinalizePillarBlock,
            success: false,
            status: 255,
            error_code: "PILLAR_FAILED".to_string(),
            block_period: 10,
            pbft_block_hash: hash(99),
            pillar_block_hash: hash(55),
            pillar_vote_count: 0,
        },
    );
    assert!(!failed.accepted);
    assert_eq!(
        failed.status,
        PbftFinalizationPillarPreflightStatus::ActionFailed
    );
}
