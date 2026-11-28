//! Checks dynamic lambda plans, storage lookup, and annualization.

use super::*;

#[test]
fn annualized_rate_preserves_checked_arithmetic_and_truncation() {
    assert_eq!(calc_blocks_per_year(500, 400), Some(22_525_714));
    assert_eq!(calc_blocks_per_year(2_000, 400), Some(7_167_272));
    assert_eq!(calc_blocks_per_year(0, 0), None);
    assert_eq!(calc_blocks_per_year(0, 1), None);
    assert_eq!(calc_blocks_per_year(u32::MAX, u32::MAX), Some(2));
}

#[test]
fn dynamic_lambda_decreases_on_exact_interval_and_round_one() {
    let plan = plan_pbft_dynamic_lambda(dynamic_lambda_fact());

    assert_eq!(plan.status, PbftFinalizationStatus::Accepted);
    assert!(plan.apply_dynamic_lambda_update);
    assert_eq!(plan.period_lambda, 1_500);
    assert_eq!(plan.blocks_per_year, 9_275_294);
    assert_eq!(plan.rounds_count_dynamic_lambda, 0);
    assert_eq!(plan.dynamic_lambda, 1_490);
    assert!(plan.decreased_dynamic_lambda);
    assert!(!plan.increased_dynamic_lambda);
}

#[test]
fn dynamic_lambda_increases_for_late_round_and_clamps_to_max() {
    let mut fact = dynamic_lambda_fact();
    fact.finalized_period = 21;
    fact.finalized_round = 2;
    fact.pre_adjust_rounds_count_dynamic_lambda = 3;
    fact.pre_adjust_dynamic_lambda = 1_495;

    let plan = plan_pbft_dynamic_lambda(fact);

    assert_eq!(plan.status, PbftFinalizationStatus::Accepted);
    assert_eq!(plan.period_lambda, 2_000);
    assert_eq!(plan.rounds_count_dynamic_lambda, 5);
    assert_eq!(plan.dynamic_lambda, 1_500);
    assert!(!plan.decreased_dynamic_lambda);
    assert!(plan.increased_dynamic_lambda);
}

#[test]
fn dynamic_lambda_decrease_then_increase_preserves_legacy_order() {
    let mut fact = dynamic_lambda_fact();
    fact.finalized_round = 2;
    fact.pre_adjust_rounds_count_dynamic_lambda = 8;
    fact.pre_adjust_dynamic_lambda = 1_000;

    let plan = plan_pbft_dynamic_lambda(fact);

    assert_eq!(plan.rounds_count_dynamic_lambda, 0);
    assert_eq!(plan.dynamic_lambda, 1_000);
    assert!(plan.decreased_dynamic_lambda);
    assert!(plan.increased_dynamic_lambda);
}

#[test]
fn dynamic_lambda_disabled_uses_dpos_rate_without_mutation() {
    let mut fact = dynamic_lambda_fact();
    fact.dynamic_lambda_active = false;

    let plan = plan_pbft_dynamic_lambda(fact);

    assert_eq!(plan.status, PbftFinalizationStatus::Accepted);
    assert!(!plan.apply_dynamic_lambda_update);
    assert_eq!(plan.period_lambda, 0);
    assert_eq!(plan.blocks_per_year, 500);
    assert_eq!(plan.rounds_count_dynamic_lambda, 9);
    assert_eq!(plan.dynamic_lambda, 1_500);
}

#[test]
fn loads_finalization_last_period_lambda_from_storage() {
    let temp_dir = unique_temp_dir("rustaxa_consensus_pbft_finalize_lambda_read");
    {
        let storage =
            Storage::new(Config::new(temp_dir.clone())).expect("storage should initialize");
        storage
            .metadata()
            .write_period_lambda(10, 1_500)
            .expect("period lambda should persist");

        let lookup = load_pbft_finalization_last_period_lambda(&storage, 11)
            .expect("period lambda lookup should succeed");

        assert_eq!(
            lookup,
            PbftFinalizationPeriodLambdaLookup {
                found: true,
                value: 1_500,
            }
        );
    }

    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn reports_missing_finalization_last_period_lambda() {
    let temp_dir = unique_temp_dir("rustaxa_consensus_pbft_finalize_lambda_missing");
    {
        let storage =
            Storage::new(Config::new(temp_dir.clone())).expect("storage should initialize");

        let lookup = load_pbft_finalization_last_period_lambda(&storage, 11)
            .expect("missing period lambda lookup should succeed");

        assert_eq!(
            lookup,
            PbftFinalizationPeriodLambdaLookup {
                found: false,
                value: 0,
            }
        );
    }

    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn dynamic_lambda_rejects_invalid_interval() {
    let mut fact = dynamic_lambda_fact();
    fact.config.lambda_change_interval = 0;

    let plan = plan_pbft_dynamic_lambda(fact);

    assert_eq!(plan.status, PbftFinalizationStatus::ContractError);
    assert!(plan.apply_dynamic_lambda_update);
    assert_eq!(plan.dynamic_lambda, 1_500);
}
