use super::*;

#[test]
fn external_evm_rewards_plan_is_head_and_generation_bound_without_live_mutation() {
    let path = temp_db_path("external-evm-rewards-plan-binding");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let final_chain = new_final_chain(storage, 1_000_000, 0, Vec::new(), Vec::new());
    let fact = FinalizedRewardsPeriodFact {
        period: 1,
        block_author: H160::from_low_u64_be(7),
        blocks_per_year: 1,
        dpos_eligible_total_vote_count: 0,
        transactions: Vec::new(),
        dag_blocks: Vec::new(),
        cert_votes: Vec::new(),
    };

    let plan = final_chain
        .plan_external_evm_rewards_stats([0x44; 32], fact.clone())
        .unwrap();
    assert_eq!(plan.request_id, [0x44; 32]);
    assert_eq!(plan.period, 1.into());
    assert!(!plan.distribution_stats.is_empty());
    assert_eq!(
        final_chain.rewards_stats_runtime.lock().unwrap().generation,
        0,
        "planning must not mutate the live runtime"
    );
    final_chain
        .validate_external_evm_rewards_stats_plan(&plan)
        .unwrap();

    final_chain.rewards_stats_runtime.lock().unwrap().generation += 1;
    assert!(
        final_chain
            .validate_external_evm_rewards_stats_plan(&plan)
            .unwrap_err()
            .to_string()
            .contains("RUNTIME_GENERATION_MISMATCH")
    );
    let generation = final_chain.rewards_stats_runtime.lock().unwrap().generation;
    assert!(
        final_chain
            .plan_external_evm_rewards_stats(
                [0x55; 32],
                FinalizedRewardsPeriodFact { period: 2, ..fact },
            )
            .unwrap_err()
            .to_string()
            .contains("HEAD_MISMATCH")
    );
    assert_eq!(
        final_chain.rewards_stats_runtime.lock().unwrap().generation,
        generation,
        "failed planning must leave the live runtime unchanged"
    );
    drop(final_chain);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn external_evm_position_codec_preserves_u32_max_schema() {
    let position = FinalChainTransactionPosition::new(u32::MAX);
    let location = external_evm_transaction_location_rlp(7.into(), position, true);
    let location_rlp = Rlp::new(&location);
    assert_eq!(location_rlp.val_at::<u32>(1).unwrap(), u32::MAX);

    let plan = FinalChainExternalEvmPublicationPlan {
        transaction_publications: vec![
            crate::final_chain_execution::FinalChainExternalEvmTransactionPublication {
                transaction_hash: [9; 32],
                position,
                is_system: true,
                transaction_rlp: vec![0xc0],
                receipt_rlp: vec![0xc0],
            },
        ],
        ..Default::default()
    };
    let encoded = encode_external_evm_publication_plan(&plan);
    let decoded = decode_external_evm_publication_plan(&Rlp::new(&encoded)).unwrap();
    assert_eq!(decoded.transaction_publications[0].position, position);
    assert_eq!(encode_external_evm_publication_plan(&decoded), encoded);
}

#[test]
fn external_evm_publication_marker_rejects_malformed_bloom_immediately() {
    let encoded =
        encode_external_evm_publication_plan(&FinalChainExternalEvmPublicationPlan::default());
    let encoded_rlp = Rlp::new(&encoded);
    let mut malformed = RlpStream::new_list(encoded_rlp.item_count().unwrap());
    for index in 0..encoded_rlp.item_count().unwrap() {
        if index == 7 {
            malformed.append(&[0u8; 255].as_slice());
        } else {
            malformed.append_raw(encoded_rlp.at(index).unwrap().as_raw(), 1);
        }
    }
    let error = decode_external_evm_publication_plan(&Rlp::new(&malformed.out())).unwrap_err();
    assert!(
        error
            .to_string()
            .starts_with("FINAL_CHAIN_EVM_PUBLICATION_INDEXED_LOG_BLOOM_INVALID_LENGTH:")
    );
}

#[test]
fn external_evm_publication_marker_rejects_legacy_system_payload_gap() {
    let encoded =
        encode_external_evm_publication_plan(&FinalChainExternalEvmPublicationPlan::default());
    let encoded_rlp = Rlp::new(&encoded);
    let mut legacy = RlpStream::new_list(encoded_rlp.item_count().unwrap());
    for index in 0..encoded_rlp.item_count().unwrap() {
        if index == 9 {
            legacy.begin_list(1);
            legacy.begin_list(4);
            legacy.append(&[7u8; 32].as_slice());
            legacy.append(&0u32);
            legacy.append(&true);
            legacy.append(&vec![0xc0]);
        } else {
            legacy.append_raw(encoded_rlp.at(index).unwrap().as_raw(), 1);
        }
    }
    let error = decode_external_evm_publication_plan(&Rlp::new(&legacy.out())).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("no recoverable canonical payload")
    );
}
