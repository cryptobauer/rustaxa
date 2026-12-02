//! Checks replay ranges and durable finalized period data.

use super::*;

fn finalized_dag_bundle_rlp() -> (Vec<u8>, Vec<H256>) {
    let mut compact_block = RlpStream::new_list(7);
    compact_block.append(&H256::from_low_u64_be(1));
    compact_block.append(&7u64);
    compact_block.append(&123u64);
    compact_block.append(&vec![0x44, 0x55]);
    compact_block.append_list(&[H256::from_low_u64_be(2)]);
    compact_block.append(&vec![0x66; 65]);
    compact_block.append(&99u64);

    let mut canonical_block = RlpStream::new_list(8);
    canonical_block.append(&H256::from_low_u64_be(1));
    canonical_block.append(&7u64);
    canonical_block.append(&123u64);
    canonical_block.append(&vec![0x44, 0x55]);
    canonical_block.append_list(&[H256::from_low_u64_be(2)]);
    let empty_transactions: Vec<H256> = Vec::new();
    canonical_block.append_list(&empty_transactions);
    canonical_block.append(&vec![0x66; 65]);
    canonical_block.append(&99u64);
    let expected_hash = keccak256(&canonical_block.out());

    let ordered_transaction_hashes = RlpStream::new_list(0);
    let mut transaction_indexes = RlpStream::new_list(1);
    transaction_indexes.begin_list(0);
    let mut compact_blocks = RlpStream::new_list(1);
    compact_blocks.append_raw(&compact_block.out(), 1);

    let mut bundle = RlpStream::new_list(3);
    bundle.append_raw(&ordered_transaction_hashes.out(), 1);
    bundle.append_raw(&transaction_indexes.out(), 1);
    bundle.append_raw(&compact_blocks.out(), 1);

    (bundle.out().to_vec(), vec![expected_hash])
}

fn period_data_with_dag_bundle(bundle: &[u8]) -> Vec<u8> {
    let mut period_data = RlpStream::new_list(4);
    period_data.append_empty_data();
    period_data.append_empty_data();
    period_data.append_raw(bundle, 1);
    period_data.begin_list(0);
    period_data.out().to_vec()
}

#[test]
fn startup_replay_range_planner_selects_final_chain_and_recent_ranges() {
    let plan = plan_pbft_manager_startup_replay_ranges(PbftManagerStartupReplayRangeFact {
        final_chain_last_block: 8,
        pbft_chain_size: 12,
        delegation_delay: 3,
        recently_finalized_factor: 2,
    });

    assert!(plan.accepted);
    assert!(plan.has_finalization_range);
    assert_eq!(plan.finalization_from_period, 9);
    assert_eq!(plan.finalization_to_period, 12);
    assert_eq!(plan.recent_from_period, 6);
    assert_eq!(plan.recent_to_period, 12);

    let caught_up = plan_pbft_manager_startup_replay_ranges(PbftManagerStartupReplayRangeFact {
        final_chain_last_block: 12,
        pbft_chain_size: 12,
        delegation_delay: 100,
        recently_finalized_factor: 2,
    });
    assert!(caught_up.accepted);
    assert!(!caught_up.has_finalization_range);
    assert_eq!(caught_up.recent_from_period, 1);
    assert_eq!(caught_up.recent_to_period, 12);
}

#[test]
fn startup_replay_range_planner_rejects_corrupted_heights() {
    let empty = plan_pbft_manager_startup_replay_ranges(PbftManagerStartupReplayRangeFact {
        final_chain_last_block: 0,
        pbft_chain_size: 0,
        delegation_delay: 1,
        recently_finalized_factor: 1,
    });
    assert!(empty.accepted);
    assert!(!empty.has_finalization_range);
    assert_eq!(empty.recent_from_period, 1);
    assert_eq!(empty.recent_to_period, 0);
    assert!(empty.error_code.is_empty());

    let ahead = plan_pbft_manager_startup_replay_ranges(PbftManagerStartupReplayRangeFact {
        final_chain_last_block: 13,
        pbft_chain_size: 12,
        delegation_delay: 1,
        recently_finalized_factor: 1,
    });
    assert!(!ahead.accepted);
    assert_eq!(
        ahead.error_code,
        "PBFT_MANAGER_STARTUP_REPLAY_FINAL_CHAIN_AHEAD"
    );
}

#[test]
fn startup_replay_period_loader_reads_period_lambda_and_finalized_dag_hashes() {
    let temp_dir = unique_temp_dir("rustaxa_consensus_pbft_manager_startup_replay");
    {
        let storage =
            Storage::new(Config::new(temp_dir.clone())).expect("storage should initialize");
        let (bundle, expected_hashes) = finalized_dag_bundle_rlp();
        let period_data = period_data_with_dag_bundle(&bundle);
        storage
            .period()
            .write(12, &period_data)
            .expect("period data should persist");
        storage
            .metadata()
            .write_period_lambda(11, 1_234)
            .expect("period lambda should persist");

        let replay = load_pbft_manager_startup_replay_period(&storage, 12, true)
            .expect("startup replay period should load");

        assert!(replay.found);
        assert_eq!(replay.period_data_rlp, period_data);
        assert_eq!(replay.finalized_dag_hashes, expected_hashes);
        assert_eq!(replay.period_lambda, Some(1_234));
    }

    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn startup_replay_period_loader_reports_missing_period_data_without_fallback() {
    let temp_dir = unique_temp_dir("rustaxa_consensus_pbft_manager_startup_replay_missing");
    {
        let storage =
            Storage::new(Config::new(temp_dir.clone())).expect("storage should initialize");

        let replay = load_pbft_manager_startup_replay_period(&storage, 99, true)
            .expect("missing startup replay period should be explicit");

        assert!(!replay.found);
        assert!(replay.period_data_rlp.is_empty());
        assert!(replay.finalized_dag_hashes.is_empty());
        assert_eq!(replay.period_lambda, None);
    }

    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn startup_replay_accepts_period_without_finalized_dag_bundle() {
    let temp_dir = unique_temp_dir("rustaxa_consensus_pbft_manager_startup_empty_dag");
    {
        let storage =
            Storage::new(Config::new(temp_dir.clone())).expect("storage should initialize");
        let mut period_data = RlpStream::new_list(4);
        period_data.append_empty_data();
        period_data.append_empty_data();
        period_data.append_empty_data();
        period_data.begin_list(0);
        storage.period().write(1, &period_data.out()).unwrap();

        let replay = load_pbft_manager_startup_replay_period(&storage, 1, false)
            .expect("empty finalized DAG bundle is canonical");
        assert!(replay.found);
        assert!(replay.finalized_dag_hashes.is_empty());
    }
    let _ = std::fs::remove_dir_all(temp_dir);
}
