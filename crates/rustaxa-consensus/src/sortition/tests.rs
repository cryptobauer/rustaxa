use super::*;
use rlp::RlpStream;
use rustaxa_storage::{Config, Storage};
use std::path::PathBuf;
use std::sync::Arc;

#[test]
fn runtime_values_constructor_preserves_complete_flat_config() {
    let config =
        SortitionConfig::from_runtime_values(101, 2, 7, 9, 1_500, 11, 4_900, 5_100, 200, 50);
    assert_eq!(config.params.vrf.threshold_upper, 101);
    assert_eq!(
        config.params.vdf,
        VdfParams {
            difficulty_min: 2,
            difficulty_max: 7,
            difficulty_stale: 9,
            lambda_bound: 1_500
        }
    );
    assert_eq!(config.changes_count_for_average, 11);
    assert_eq!(config.dag_efficiency_targets, (4_900, 5_100));
    assert_eq!(
        (config.changing_interval, config.computation_interval),
        (200, 50)
    );
}

fn unique_temp_dir(prefix: &str) -> PathBuf {
    crate::test_paths::new_path(prefix)
}

fn default_cfg() -> SortitionTuningConfig {
    SortitionTuningConfig {
        dag_efficiency_targets: (48 * ONE_PERCENT, 52 * ONE_PERCENT),
        threshold_upper_min: 100,
    }
}

fn runtime_cfg() -> SortitionConfig {
    SortitionConfig {
        params: SortitionParams {
            vrf: VrfParams {
                threshold_upper: 10_000,
            },
            vdf: VdfParams {
                difficulty_min: 16,
                difficulty_max: 21,
                difficulty_stale: 23,
                lambda_bound: 1500,
            },
        },
        changes_count_for_average: 10,
        dag_efficiency_targets: (48 * ONE_PERCENT, 52 * ONE_PERCENT),
        changing_interval: 1,
        computation_interval: 1,
    }
}

fn storage_at(path: PathBuf) -> Arc<Storage> {
    Arc::new(Storage::new(Config::new(path)).expect("storage should initialize"))
}

#[test]
fn sortition_service_clones_share_one_restored_runtime() {
    let path = unique_temp_dir("sortition_service_shared_owner");
    let service =
        SortitionService::restore(runtime_cfg(), storage_at(path.clone())).expect("restore");
    let clone = service.clone();

    let initial_change_count = service.lock().expect("service lock").params_changes().len();
    clone
        .lock()
        .expect("clone lock")
        .record_finalized_period(1, Some(50 * ONE_PERCENT), 1)
        .expect("record finalized period");
    assert_eq!(
        service
            .lock()
            .expect("original lock")
            .params_changes()
            .len(),
        initial_change_count + 1
    );

    drop(clone);
    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn sortition_service_maps_poisoned_owner_lock_to_stable_error() {
    let path = unique_temp_dir("sortition_service_poison");
    let service =
        SortitionService::restore(runtime_cfg(), storage_at(path.clone())).expect("restore");
    let poisoner = service.clone();
    let _ = std::thread::spawn(move || {
        let _guard = poisoner.manager.lock().expect("lock before poison");
        panic!("poison native sortition owner");
    })
    .join();

    let error = match service.lock() {
        Ok(_) => panic!("poisoned lock must fail"),
        Err(error) => error,
    };
    assert_eq!(
        error.to_string(),
        "DAG_TRANSACTION_SERVICE_SORTITION_LOCK_POISONED"
    );

    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

fn pbft_block_rlp(period: u64, pivot: H256) -> Vec<u8> {
    let mut block = RlpStream::new_list(8);
    block.append(&H256::from_low_u64_be(1));
    block.append(&pivot);
    block.append(&H256::from_low_u64_be(2));
    block.append(&H256::from_low_u64_be(3));
    block.append(&period);
    block.append(&123_u64);
    block.begin_list(0);
    block.append(&vec![0_u8; 65]);
    block.out().to_vec()
}

fn finalized_dag_bundle_rlp(block_ref_counts: &[usize]) -> Vec<u8> {
    let mut bundle = RlpStream::new_list(3);
    bundle.begin_list(4);
    for idx in 0..4_u64 {
        bundle.append(&H256::from_low_u64_be(idx + 10));
    }
    bundle.begin_list(block_ref_counts.len());
    for refs in block_ref_counts {
        bundle.begin_list(*refs);
        for idx in 0..*refs {
            bundle.append(&idx);
        }
    }
    bundle.begin_list(block_ref_counts.len());
    for _ in block_ref_counts {
        bundle.begin_list(7);
        bundle.append(&H256::zero());
        bundle.append(&1_u64);
        bundle.append(&1_u64);
        bundle.append(&Vec::<u8>::new());
        bundle.begin_list(0);
        bundle.append(&vec![0_u8; 65]);
        bundle.append(&0_u64);
    }
    bundle.out().to_vec()
}

fn period_data_rlp(
    period: u64,
    pivot: H256,
    unique_transactions: usize,
    block_ref_counts: &[usize],
) -> Vec<u8> {
    let pbft_block = pbft_block_rlp(period, pivot);
    let dag_bundle = finalized_dag_bundle_rlp(block_ref_counts);
    let mut period_data = RlpStream::new_list(4);
    period_data.append_raw(&pbft_block, 1);
    period_data.append_empty_data();
    period_data.append_raw(&dag_bundle, 1);
    period_data.begin_list(unique_transactions);
    for idx in 0..unique_transactions {
        period_data.begin_list(9);
        period_data.append(&0_u64);
        period_data.append(&0_u64);
        period_data.append(&0_u64);
        period_data.append(&H256::from_low_u64_be(idx as u64 + 100));
        period_data.append(&Vec::<u8>::new());
        period_data.append(&0_u64);
        period_data.append(&0_u64);
        period_data.append(&0_u64);
        period_data.append(&0_u64);
    }
    period_data.out().to_vec()
}

#[test]
fn dag_efficiency_is_hundred_percent_when_no_transaction_refs() {
    assert_eq!(calculate_dag_efficiency(0, 0).unwrap(), HUNDRED_PERCENT);
}

#[test]
fn dag_efficiency_matches_unique_over_total_references() {
    assert_eq!(calculate_dag_efficiency(70, 100).unwrap(), 70 * ONE_PERCENT);
}

#[test]
fn target_midpoint_handles_full_width_config_values() {
    let mut config = runtime_cfg();
    config.dag_efficiency_targets = (u16::MAX - 1, u16::MAX);
    assert_eq!(config.target_efficiency(), u16::MAX - 1);
    assert_eq!(config.tuning_config().target_efficiency(), u16::MAX - 1);
}

#[test]
fn dag_efficiency_handles_maximum_counts() {
    assert_eq!(
        calculate_dag_efficiency(usize::MAX, usize::MAX).unwrap(),
        HUNDRED_PERCENT
    );
}

#[test]
fn dag_efficiency_rejects_impossible_unique_count() {
    assert!(calculate_dag_efficiency(101, 100).is_err());
}

#[test]
fn upper_range_is_unchanged_inside_target_band() {
    let params = [SortitionParamsChange {
        period: 0,
        interval_efficiency: 50 * ONE_PERCENT,
        threshold_upper: 1500,
    }];

    let new_upper = get_new_upper_range(50 * ONE_PERCENT, 1500, &params, default_cfg()).unwrap();
    assert_eq!(new_upper, 1500);
}

#[test]
fn lower_efficiency_without_history_reduces_threshold() {
    let params = [SortitionParamsChange {
        period: 0,
        interval_efficiency: 50 * ONE_PERCENT,
        threshold_upper: 2000,
    }];

    let new_upper = get_new_upper_range(25 * ONE_PERCENT, 2000, &params, default_cfg()).unwrap();
    assert_eq!(new_upper, 2000 - i32::from(u16::MAX / 20));
}

#[test]
fn higher_efficiency_without_history_increases_threshold() {
    let params = [SortitionParamsChange {
        period: 0,
        interval_efficiency: 50 * ONE_PERCENT,
        threshold_upper: 2000,
    }];

    let new_upper = get_new_upper_range(75 * ONE_PERCENT, 2000, &params, default_cfg()).unwrap();
    assert_eq!(new_upper, 2000 + i32::from(u16::MAX / 20));
}

#[test]
fn history_can_choose_midpoint_between_last_and_closest() {
    let cfg = default_cfg();
    let params = [
        SortitionParamsChange {
            period: 10,
            interval_efficiency: 75 * ONE_PERCENT,
            threshold_upper: 4776,
        },
        SortitionParamsChange {
            period: 20,
            interval_efficiency: 65 * ONE_PERCENT,
            threshold_upper: 6086,
        },
        SortitionParamsChange {
            period: 40,
            interval_efficiency: 55 * ONE_PERCENT,
            threshold_upper: 7396,
        },
    ];
    let last_threshold_upper = params.last().unwrap().threshold_upper;

    let new_upper =
        get_new_upper_range(47 * ONE_PERCENT, last_threshold_upper, &params, cfg).unwrap();
    assert_eq!(new_upper, (6086 + 7396) / 2);
}

#[test]
fn threshold_is_clamped_to_bounds() {
    let cfg = default_cfg();
    assert_eq!(clamp_threshold_upper(-10, cfg), cfg.threshold_upper_min);
    assert_eq!(
        clamp_threshold_upper(i32::from(u16::MAX) + 500, cfg),
        u16::MAX
    );
    assert_eq!(clamp_threshold_upper(1234, cfg), 1234);
}

#[test]
fn params_change_rlp_matches_cpp_field_order() {
    let change = SortitionParamsChange {
        period: 2,
        interval_efficiency: 27 * ONE_PERCENT,
        threshold_upper: 1300,
    };

    let decoded = SortitionParamsChange::from_rlp_bytes(&change.to_rlp_bytes()).unwrap();

    assert_eq!(decoded, change);
}

#[test]
fn runtime_manager_initializes_default_change_when_storage_is_empty() {
    let (manager, default_change) =
        SortitionParamsManager::from_persisted_rlp(runtime_cfg(), Vec::new()).unwrap();

    let default_change = default_change.unwrap();
    assert_eq!(default_change.period, 0);
    assert_eq!(default_change.interval_efficiency, 50 * ONE_PERCENT);
    assert_eq!(default_change.threshold_upper, 10_000);
    assert_eq!(manager.params_changes().len(), 1);
}

#[test]
fn runtime_manager_restores_threshold_from_latest_change() {
    let latest = SortitionParamsChange {
        period: 10,
        interval_efficiency: 75 * ONE_PERCENT,
        threshold_upper: 12_000,
    };

    let (manager, default_change) =
        SortitionParamsManager::from_persisted_rlp(runtime_cfg(), vec![latest.to_rlp_bytes()])
            .unwrap();

    assert!(default_change.is_none());
    assert_eq!(manager.current_params().vrf.threshold_upper, 12_000);
}

#[test]
fn runtime_manager_records_and_emits_threshold_change() {
    let (mut manager, _) =
        SortitionParamsManager::from_persisted_rlp(runtime_cfg(), Vec::new()).unwrap();

    let change = manager
        .record_finalized_period(10, Some(25 * ONE_PERCENT), 1)
        .unwrap()
        .unwrap();

    assert_eq!(change.period, 10);
    assert_eq!(change.interval_efficiency, 25 * ONE_PERCENT);
    assert_eq!(change.threshold_upper, 10_000 - u16::MAX / 20);
    assert_eq!(
        manager.current_params().vrf.threshold_upper,
        change.threshold_upper
    );
}

#[test]
fn runtime_manager_preview_does_not_mutate_until_recorded() {
    let (mut manager, _) =
        SortitionParamsManager::from_persisted_rlp(runtime_cfg(), Vec::new()).unwrap();

    let preview = manager
        .preview_finalized_period(10, Some(25 * ONE_PERCENT), 1)
        .unwrap()
        .unwrap();

    assert_eq!(preview.period, 10);
    assert_eq!(manager.current_params().vrf.threshold_upper, 10_000);
    assert_eq!(manager.params_changes().len(), 1);

    let committed = manager
        .record_finalized_period(10, Some(25 * ONE_PERCENT), 1)
        .unwrap()
        .unwrap();

    assert_eq!(committed, preview);
    assert_eq!(
        manager.current_params().vrf.threshold_upper,
        committed.threshold_upper
    );
    assert_eq!(manager.params_changes().len(), 2);
}

#[test]
fn storage_runtime_persists_default_change() {
    let temp_dir = unique_temp_dir("rustaxa_consensus_sortition_default");
    {
        let storage = storage_at(temp_dir.clone());
        let manager = SortitionParamsManager::from_storage(runtime_cfg(), storage.clone())
            .expect("manager should initialize");

        assert_eq!(manager.params_changes().len(), 1);
        let stored = storage
            .metadata()
            .last_sortition_params_changes_rlp(10)
            .expect("storage lookup should succeed");
        assert_eq!(stored.len(), 1);
        let change = SortitionParamsChange::from_rlp_bytes(&stored[0])
            .expect("default change should decode");
        assert_eq!(change.period, 0);
        assert_eq!(change.threshold_upper, 10_000);
    }
    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[test]
fn storage_runtime_params_for_period_reads_rust_storage() {
    let temp_dir = unique_temp_dir("rustaxa_consensus_sortition_period_lookup");
    {
        let storage = storage_at(temp_dir.clone());
        let change = SortitionParamsChange {
            period: 10,
            interval_efficiency: 5_000,
            threshold_upper: 1_234,
        };
        storage
            .metadata()
            .write_sortition_params_change(10, &change.to_rlp_bytes())
            .expect("change should persist");
        let manager = SortitionParamsManager::from_storage(runtime_cfg(), storage)
            .expect("manager should initialize");

        let params = manager
            .params_for_period_from_storage(11)
            .expect("storage lookup should succeed");
        assert_eq!(params.vrf.threshold_upper, 1_234);
    }
    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[test]
fn storage_runtime_replays_period_data_from_rust_storage() {
    let temp_dir = unique_temp_dir("rustaxa_consensus_sortition_replay");
    {
        let storage = storage_at(temp_dir.clone());
        storage
            .period()
            .write(
                1,
                &period_data_rlp(1, H256::from_low_u64_be(42), 2, &[2, 2]),
            )
            .expect("period data should persist");

        let manager = SortitionParamsManager::from_storage(runtime_cfg(), storage)
            .expect("manager should initialize");
        assert_eq!(
            manager
                .average_dag_efficiency()
                .expect("replayed average should exist"),
            5_000
        );
    }
    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[test]
fn adaptive_restart_floor_moves_with_the_durable_checkpoint() -> Result<()> {
    let path = unique_temp_dir("sortition_restart_floor");
    let storage = storage_at(path.clone());
    let mut manager = SortitionParamsManager::from_storage(runtime_cfg(), storage.clone())?;
    assert_eq!(manager.restart_replay_floor(4)?, Some(1));
    manager
        .record_finalized_period_and_persist(2, Some(5_000), 1)?
        .expect("period 2 records a sortition change");
    assert_eq!(manager.restart_replay_floor(2)?, None);
    assert_eq!(manager.restart_replay_floor(4)?, Some(3));

    storage.period().write(
        3,
        &period_data_rlp(3, H256::from_low_u64_be(42), 2, &[2, 2]),
    )?;
    let restored = SortitionParamsManager::from_storage(runtime_cfg(), storage.clone())?;
    assert_eq!(restored.restart_replay_floor(4)?, Some(3));
    assert_eq!(restored.average_dag_efficiency()?, 5_000);

    let mut fixed = runtime_cfg();
    fixed.changing_interval = 0;
    let fixed = SortitionParamsManager::from_storage(fixed, storage.clone())?;
    assert_eq!(fixed.restart_replay_floor(4)?, None);

    storage
        .metadata()
        .write_sortition_params_change(2, &[0xc0])?;
    assert!(restored.restart_replay_floor(4).is_err());
    drop((fixed, restored, manager, storage));
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn storage_runtime_persists_emitted_change_before_live_commit() {
    let temp_dir = unique_temp_dir("rustaxa_consensus_sortition_persist");
    {
        let storage = storage_at(temp_dir.clone());
        let mut manager = SortitionParamsManager::from_storage(runtime_cfg(), storage.clone())
            .expect("manager should initialize");

        let change = manager
            .record_finalized_period_and_persist(9, Some(50 * ONE_PERCENT), 1)
            .expect("change should persist")
            .expect("changing interval should emit");
        let stored = storage
            .metadata()
            .params_change_for_period_rlp(9)
            .expect("storage lookup should succeed")
            .expect("change should be durable");
        assert_eq!(
            SortitionParamsChange::from_rlp_bytes(&stored).unwrap(),
            change
        );
        assert_eq!(
            manager.current_params().vrf.threshold_upper,
            change.threshold_upper
        );
    }
    let _ = std::fs::remove_dir_all(&temp_dir);
}
