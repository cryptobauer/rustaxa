use super::*;

#[test]
fn storage_only_query_rejects_live_final_chain_dpos_reads() {
    let (path, storage) = test_storage("dpos_requires_live_root");
    let api = ConsensusQueryApi::new(storage);

    let error = api
        .final_chain_dpos_eligible_total_vote_count(0)
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("CONSENSUS_QUERY_LIVE_FINAL_CHAIN_UNAVAILABLE")
    );
    assert!(
        api.final_chain_dpos_eligible_vote_count(0, [0; 20])
            .is_err()
    );
    assert!(api.final_chain_dpos_validators_total_stakes(0).is_err());
    assert!(api.final_chain_dpos_total_amount_delegated(0).is_err());
    assert!(api.final_chain_dpos_yield(0).is_err());
    assert!(api.final_chain_dpos_total_supply(0).is_err());

    drop(api);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn query_api_reads_final_chain_block_view_and_pbft_hash_from_storage() {
    let (path, storage) = test_storage("block_view");
    let api = ConsensusQueryApi::new(storage.clone());
    let block_hash = H256::from_low_u64_be(77);
    let pbft_block_rlp = vec![0xC2, 0x01, 0x02];
    let query_bloom = {
        let mut bloom = [0u8; 256];
        bloom[255] = 0x80;
        bloom
    };
    let mut root_chunk = rustaxa_storage::zero_final_chain_log_bloom_chunk();
    root_chunk[0] = query_bloom.into();
    let mut leaf_chunk = rustaxa_storage::zero_final_chain_log_bloom_chunk();
    leaf_chunk[9] = query_bloom.into();
    storage
        .period()
        .write(9, &period_data_rlp(&pbft_block_rlp))
        .unwrap();
    storage
        .final_chain()
        .write_block_header(9, block_hash, &stored_header_rlp(), &[])
        .unwrap();
    storage
        .final_chain()
        .write_conformance_lookup_rows(
            1,
            &9u64.to_le_bytes(),
            9,
            block_hash,
            &stored_header_rlp(),
            H256::zero(),
            &[0xC0],
            rustaxa_storage::final_chain_log_bloom_chunk_id(1, 0).unwrap(),
            &rustaxa_storage::encode_final_chain_log_bloom_chunk(&root_chunk),
            9,
            &[0xC0],
        )
        .unwrap();
    storage
        .final_chain()
        .write_conformance_lookup_rows(
            1,
            &9u64.to_le_bytes(),
            9,
            block_hash,
            &stored_header_rlp(),
            H256::zero(),
            &[0xC0],
            rustaxa_storage::final_chain_log_bloom_chunk_id(0, 0).unwrap(),
            &rustaxa_storage::encode_final_chain_log_bloom_chunk(&leaf_chunk),
            9,
            &[0xC0],
        )
        .unwrap();

    let view = api.final_chain_block_by_number(9).unwrap();
    assert!(view.found);
    assert_eq!(view.number, 9);
    assert_eq!(view.hash, block_hash.0);
    assert_eq!(view.parent_hash, H256::from_low_u64_be(1).0);
    assert_eq!(view.state_root, H256::from_low_u64_be(2).0);
    assert_eq!(view.transactions_root, H256::from_low_u64_be(3).0);
    assert_eq!(view.receipts_root, H256::from_low_u64_be(4).0);
    assert_eq!(view.log_bloom, vec![0xAA; 256]);
    assert_eq!(view.gas_used, 55);
    assert_eq!(view.total_reward, U256::from(66u64).to_big_endian());
    assert!(!view.stored_header_rlp.is_empty());
    assert!(view.has_pbft_hash);
    assert_eq!(view.pbft_block_hash, keccak256(&pbft_block_rlp).0);

    let lookup = api.pbft_block_hash_by_period(9).unwrap();
    assert!(lookup.found);
    assert_eq!(lookup.hash, view.pbft_block_hash);
    assert_eq!(api.final_chain_last_block_number().unwrap(), 9);
    storage.metadata().write_period_lambda(9, 1234).unwrap();
    let sortition_change = SortitionParamsChange {
        period: 8,
        interval_efficiency: 4_200,
        threshold_upper: 1_234,
    };
    storage
        .metadata()
        .write_sortition_params_change(8, &sortition_change.to_rlp_bytes())
        .unwrap();
    let status_dag_block_rlp = dag_block_rlp();
    let status_dag_block_hash = keccak256(&status_dag_block_rlp);
    storage
        .dag()
        .write(status_dag_block_hash, 5, 1, &status_dag_block_rlp)
        .unwrap();
    storage.dag().write_proposal_period_at_level(5, 8).unwrap();
    storage
        .metadata()
        .write_status_field(StatusField::ExecutedBlkCount as u8, 21)
        .unwrap();
    storage
        .metadata()
        .write_status_field(StatusField::ExecutedTrxCount as u8, 34)
        .unwrap();
    storage
        .metadata()
        .write_status_field(StatusField::DagBlkCount as u8, 55)
        .unwrap();
    storage
        .metadata()
        .write_status_field(StatusField::TrxCount as u8, 89)
        .unwrap();
    assert_eq!(
        api.period_lambda_by_period(9).unwrap(),
        QueryPeriodLambda {
            found: true,
            value: 1234
        }
    );
    assert!(!api.period_lambda_by_period(10).unwrap().found);
    assert_eq!(
        api.proposal_period_for_dag_level(5).unwrap(),
        QueryNumberLookup {
            found: true,
            value: 8
        }
    );
    assert!(!api.proposal_period_for_dag_level(6).unwrap().found);
    assert_eq!(
        api.sortition_params_change_by_period(8).unwrap(),
        SortitionParamsChangeView {
            found: true,
            period: 8,
            interval_efficiency: 4_200,
            threshold_upper: 1_234,
            threshold_upper_min: THRESHOLD_UPPER_MIN_VALUE,
        }
    );
    assert_eq!(
        api.sortition_params_change_by_period(9).unwrap(),
        SortitionParamsChangeView {
            found: true,
            period: 8,
            interval_efficiency: 4_200,
            threshold_upper: 1_234,
            threshold_upper_min: THRESHOLD_UPPER_MIN_VALUE,
        }
    );
    assert!(!api.sortition_params_change_by_period(7).unwrap().found);
    storage
        .metadata()
        .write_sortition_params_change(10, &[0xC1])
        .unwrap();
    assert!(api.sortition_params_change_by_period(10).is_err());
    assert_eq!(
        api.chain_stats().unwrap(),
        ChainStatsView {
            pbft_period: 9,
            non_empty_pbft_periods: 9,
            dag_blocks_count: 55,
            transactions_count: 89,
            dag_blocks_executed: 21,
            transactions_executed: 34
        }
    );
    assert_eq!(
        api.consensus_status().unwrap(),
        ConsensusStatusView {
            final_block_number: 9,
            latest_dag_level: 5,
            latest_dag_period_found: true,
            latest_dag_period: 8,
        }
    );
    assert_eq!(
        api.final_chain_block_number_by_hash(block_hash.into())
            .unwrap(),
        QueryNumberLookup {
            found: true,
            value: 9
        }
    );
    assert!(
        !api.final_chain_block_number_by_hash([0x99; 32])
            .unwrap()
            .found
    );
    assert_eq!(
        api.final_chain_blocks_with_bloom(query_bloom, 1, 9)
            .unwrap(),
        vec![9]
    );
    assert!(
        api.final_chain_blocks_with_bloom([0x11; 256], 1, 9)
            .unwrap()
            .is_empty()
    );

    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn query_api_returns_not_found_for_missing_public_rows() {
    let (path, storage) = test_storage("missing");
    let api = ConsensusQueryApi::new(storage.clone());

    assert!(!api.final_chain_block_by_number(44).unwrap().found);
    assert!(!api.pbft_block_hash_by_period(44).unwrap().found);
    assert!(!api.pbft_schedule_block_by_period(44).unwrap().found);
    assert!(!api.pbft_node_version_by_period(44).unwrap().found);
    assert!(!api.sortition_params_change_by_period(44).unwrap().found);

    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn query_api_reads_dag_block_view_and_finalized_period_from_storage() {
    let (path, storage) = test_storage("dag_block_view");
    let api = ConsensusQueryApi::new(storage.clone());
    let block_rlp = dag_block_rlp();
    let block_hash = keccak256(&block_rlp);
    let mut observed = DagBlockView::from_observed_rlp(&block_rlp).unwrap();
    assert!(!observed.finalized_period_found);
    storage.dag().write(block_hash, 5, 1, &block_rlp).unwrap();
    storage.dag().write_period(block_hash, 9, 2).unwrap();

    let view = api.dag_block_by_hash(block_hash.0).unwrap();
    assert!(view.found);
    assert_eq!(view.hash, block_hash.0);
    assert_eq!(view.pivot, H256::from_low_u64_be(1).0);
    assert_eq!(view.level, 5);
    assert_eq!(view.timestamp, 123);
    assert_eq!(view.tips, vec![H256::from_low_u64_be(2).0]);
    assert_eq!(
        view.transactions,
        vec![H256::from_low_u64_be(3).0, H256::from_low_u64_be(4).0]
    );
    assert_eq!(view.trx_estimations, 987);
    assert_eq!(view.signature.len(), 65);
    assert_eq!(view.block_rlp, block_rlp);
    assert!(view.finalized_period_found);
    assert_eq!(view.finalized_period, 9);
    assert_eq!(view.vdf_proof, vec![0x11; 80]);
    assert_eq!(view.vdf_sol1, vec![0x22, 0x23]);
    assert_eq!(view.vdf_sol2, vec![0x33, 0x34]);
    assert_eq!(view.vdf_difficulty, 7);

    observed.finalized_period_found = true;
    observed.finalized_period = 9;
    observed.finalized_position = 2;
    assert_eq!(observed, view);

    let level_views = api.dag_blocks_by_level(5, 1).unwrap();
    assert_eq!(level_views.len(), 1);
    assert_eq!(level_views[0].hash, block_hash.0);
    assert_eq!(level_views[0].block_rlp, block_rlp);

    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn query_api_reads_finalized_dag_block_views_from_period_data() {
    let (path, storage) = test_storage("finalized_dag_blocks_by_period");
    let api = ConsensusQueryApi::new(storage.clone());
    let (dag_bundle, canonical_block) = signed_finalized_dag_bundle_rlp();
    storage
        .period()
        .write(7, &period_data_with_dag_bundle_rlp(&dag_bundle))
        .unwrap();

    let views = api.finalized_dag_blocks_by_period(7).unwrap();

    assert_eq!(views.len(), 1);
    let view = &views[0];
    assert!(view.found);
    assert_eq!(view.hash, keccak256(&canonical_block).0);
    assert_eq!(view.pivot, H256::from_low_u64_be(1).0);
    assert_eq!(view.level, 5);
    assert_eq!(view.timestamp, 123);
    assert_eq!(view.tips, vec![H256::from_low_u64_be(2).0]);
    assert_eq!(
        view.transactions,
        vec![H256::from_low_u64_be(3).0, H256::from_low_u64_be(4).0]
    );
    assert_eq!(view.trx_estimations, 987);
    assert!(view.finalized_period_found);
    assert_eq!(view.finalized_period, 7);
    assert_eq!(view.finalized_position, 0);
    assert_eq!(view.vdf_proof, vec![0x11; 80]);
    assert_eq!(view.vdf_sol1, vec![0x22, 0x23]);
    assert_eq!(view.vdf_sol2, vec![0x33, 0x34]);
    assert_eq!(view.vdf_difficulty, 7);
    assert!(api.finalized_dag_blocks_by_period(8).unwrap().is_empty());

    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn empty_bloom_row_supports_lookup_and_publication_after_reopen() {
    use rustaxa_storage::{Column, FinalChainBlockPublication, FinalChainLogBloomIndexUpdate};

    let (path, storage) = test_storage("empty_bloom");
    let chunk = final_chain_log_bloom_chunk_id(1, 0).unwrap();
    let mut batch = storage.create_write_batch();
    storage
        .batch_put_raw(
            &mut batch,
            Column::FinalChainLogBloomsIndex,
            chunk.as_bytes(),
            &[],
        )
        .unwrap();
    storage.commit_write_batch_with_sync(batch, true).unwrap();
    drop(storage);

    let storage = Arc::new(Storage::open_existing(Config::new(path.clone())).unwrap());
    let api = ConsensusQueryApi::new(storage.clone());
    let mut query = [0; 256];
    query[0] = 1;
    assert!(
        api.final_chain_blocks_with_bloom(query, 0, 4)
            .unwrap()
            .is_empty()
    );

    storage
        .final_chain()
        .write_block(FinalChainBlockPublication {
            log_bloom_index_update: Some(FinalChainLogBloomIndexUpdate {
                block_number: 3,
                bloom: &query.into(),
            }),
            ..FinalChainBlockPublication::new(3, H256::zero(), &stored_header_rlp(), &[])
        })
        .unwrap();
    assert_eq!(api.final_chain_blocks_with_bloom(query, 0, 4).unwrap(), [3]);
    drop(api);
    drop(storage);
    std::fs::remove_dir_all(path).unwrap();
}
