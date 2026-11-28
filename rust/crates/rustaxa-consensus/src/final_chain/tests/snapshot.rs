use super::*;

#[test]
fn external_evm_pending_marker_carries_account_snapshot_status_and_decodes_legacy_marker() {
    let plan = FinalChainExternalEvmPublicationPlan {
        request_id: [0x11; 32],
        plan_id: [0x22; 32],
        period: 7.into(),
        block_hash: [0x33; 32],
        indexed_log_bloom: FinalChainLogBloom::ZERO,
        ..Default::default()
    };
    let post_execution_state_root = [0x44; 32];
    let post_rewards_state_root = [0x55; 32];
    let intent = FinalChainExternalEvmStateCommitIntent {
        request_id: plan.request_id,
        plan_id: plan.plan_id,
        period: plan.period,
        publication_block_hash: plan.block_hash,
        prior_state: FinalChainExternalEvmCommittedStateDescriptor {
            period: FinalChainBlockNumber::GENESIS,
            state_root: [0x33; 32],
        },
        post_transaction_state_root: post_execution_state_root,
        post_rewards_state_root,
        expected_state_root: post_rewards_state_root,
        ..Default::default()
    };
    let marker = external_evm_pending_publication_marker(
        plan.clone(),
        intent.clone(),
        post_execution_state_root,
        post_rewards_state_root,
    );
    assert_eq!(
        marker.account_snapshot_status,
        FINAL_CHAIN_EVM_PUBLICATION_SNAPSHOT_STATUS_AVAILABLE
    );

    let encoded = encode_external_evm_pending_publication_marker(&marker);
    let encoded_rlp = Rlp::new(&encoded);
    assert_eq!(encoded_rlp.item_count().unwrap(), 7);
    let decoded = decode_external_evm_pending_publication_marker(&encoded).unwrap();
    assert_eq!(
        decoded.account_snapshot_status,
        FINAL_CHAIN_EVM_PUBLICATION_SNAPSHOT_STATUS_AVAILABLE
    );

    let mut legacy_stream = RlpStream::new_list(6);
    legacy_stream.append(&1u64);
    legacy_stream.append(&marker.marker_id.as_slice());
    legacy_stream.append_raw(&encode_external_evm_publication_plan(&plan), 1);
    legacy_stream.append_raw(&encode_external_evm_state_commit_intent(&intent), 1);
    legacy_stream.append(&post_execution_state_root.as_slice());
    legacy_stream.append(&post_rewards_state_root.as_slice());
    let error = decode_external_evm_pending_publication_marker(&legacy_stream.out())
        .unwrap_err()
        .to_string();
    assert!(error.contains("must contain seven fields"));
}

#[test]
fn dpos_snapshot_codec_preserves_valid_mixed_amount_encodings_byte_for_byte() {
    let validator = [0x22; 20];
    let delegator = [0x11; 20];
    let mut snapshot = sample_dpos_snapshot_with_undelegations();
    let total_stake = [vec![0; 31], vec![0x45]].concat();
    let delegation_principal = vec![0x45];
    let v1_custody = vec![0x56];
    let v2_custody = vec![0x67];
    let delegator_reward = Vec::new();
    let minted_tokens = vec![0x89];
    let _total_supply = [0x9a];
    let mut reward_per_stake = vec![0; 40];
    reward_per_stake[39] = 0xab;
    let mut reward_cursor = vec![0; 41];
    reward_cursor[40] = 0xcd;

    snapshot.total_stakes.insert(
        validator,
        StoredDposTokenAmount::from_snapshot_bytes(&total_stake, "test total stake").unwrap(),
    );
    snapshot.delegations.get_mut(&validator).unwrap().insert(
        delegator,
        StoredDposTokenAmount::from_snapshot_bytes(
            &delegation_principal,
            "test delegation principal",
        )
        .unwrap(),
    );
    snapshot.undelegations.get_mut(&delegator).unwrap()[0].amount =
        StoredDposTokenAmount::from_snapshot_bytes(&v1_custody, "test V1 custody").unwrap();
    snapshot.undelegations_v2.get_mut(&delegator).unwrap()[0].entries[0].amount =
        StoredDposTokenAmount::from_snapshot_bytes(&v2_custody, "test V2 custody").unwrap();
    snapshot.delegator_rewards.insert(
        validator,
        StoredDposTokenAmount::from_snapshot_bytes(&delegator_reward, "test delegator reward")
            .unwrap(),
    );
    snapshot.aspen_supply_state = AspenSupplyState::Unmigrated {
        minted_tokens: StoredDposTokenAmount::from_snapshot_bytes(&minted_tokens, "minted tokens")
            .unwrap(),
    };
    snapshot
        .validator_reward_per_stake
        .insert(validator, reward_per_stake.clone().into());
    snapshot
        .delegation_reward_cursors
        .get_mut(&validator)
        .unwrap()
        .insert(delegator, reward_cursor.clone().into());

    let encoded = encode_dpos_snapshot_rlp(&snapshot).unwrap();
    let decoded = decode_dpos_snapshot_rlp(&encoded).unwrap();
    assert_eq!(encode_dpos_snapshot_rlp(&decoded).unwrap(), encoded);
    assert_eq!(
        decoded.total_stakes[&validator].to_snapshot_bytes(),
        total_stake
    );
    assert_eq!(
        decoded.delegations[&validator][&delegator].to_snapshot_bytes(),
        delegation_principal
    );
    assert_eq!(
        decoded.undelegations[&delegator][0]
            .amount
            .to_snapshot_bytes(),
        v1_custody
    );
    assert_eq!(
        decoded.undelegations_v2[&delegator][0].entries[0]
            .amount
            .to_snapshot_bytes(),
        v2_custody
    );
    assert_eq!(
        decoded.delegator_rewards[&validator].to_snapshot_bytes(),
        delegator_reward
    );
    assert_eq!(
        decoded
            .aspen_supply_state
            .minted_tokens()
            .unwrap_or(&StoredDposTokenAmount::default())
            .to_snapshot_bytes(),
        minted_tokens
    );
    assert!(decoded.aspen_supply_state.total_supply().is_none());
    assert_eq!(
        decoded.validator_reward_per_stake[&validator],
        reward_per_stake
    );
    assert_eq!(
        decoded.delegation_reward_cursors[&validator][&delegator],
        reward_cursor
    );
}

#[test]
fn legacy_dpos_snapshot_decoder_rejects_malformed_u256_amount_bytes() {
    for (malformed, expected) in [
        (
            vec![0, 1],
            "FINAL_CHAIN_DPOS_STORED_AMOUNT_SHORT_LEADING_ZERO",
        ),
        (
            vec![0xee; 33],
            "FINAL_CHAIN_DPOS_STORED_AMOUNT_EXCEEDS_U256",
        ),
    ] {
        let mut raw_stakes = rlp::RlpStream::new_list(1);
        raw_stakes.begin_list(2);
        raw_stakes.append(&[0x22; 20].as_slice());
        raw_stakes.append(&malformed.as_slice());
        let snapshot = sample_dpos_snapshot_with_undelegations();
        let mut legacy = rlp::RlpStream::new_list(5);
        legacy.append_raw(&raw_stakes.out(), 1);
        append_stored_dpos_token_amount_map(&mut legacy, &snapshot.commission_rewards);
        append_validator_metadata_map(&mut legacy, &snapshot.validator_metadata);
        append_vote_count_map(&mut legacy, &snapshot.vote_counts);
        legacy.append(&snapshot.total_vote_count);
        let error = decode_dpos_snapshot_rlp(&legacy.out()).unwrap_err();
        assert!(error.to_string().contains(expected), "{error:#}");
    }
}

#[test]
fn non_genesis_dpos_queries_reject_missing_snapshot() {
    let path = temp_db_path("dpos-missing-snapshot");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x60; 20];
    let final_chain = new_final_chain_with_dpos(
        storage.clone(),
        vec![genesis_validator(validator, U256::from(10_000u64))],
        U256::from(1_000u64),
        U256::from(1_000u64),
        U256::from(30_000u64),
    );

    let err = final_chain
        .dpos_is_eligible(1.into(), validator)
        .expect_err("expected missing non-genesis DPoS snapshot");
    assert!(err.to_string().contains("snapshot for block 1"));

    let err = final_chain
        .dpos_eligible_total_vote_count(1.into())
        .expect_err("expected missing non-genesis DPoS snapshot");
    assert!(err.to_string().contains("snapshot for block 1"));

    let err = final_chain
        .dpos_validators_total_stakes(1.into())
        .expect_err("expected missing non-genesis DPoS snapshot");
    assert!(err.to_string().contains("snapshot for block 1"));

    let err = final_chain
        .dpos_validators_eligible_vote_counts(1.into())
        .expect_err("expected missing non-genesis DPoS snapshot");
    assert!(err.to_string().contains("snapshot for block 1"));

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn persisted_corrupt_account_snapshot_rejects_startup() {
    let path = temp_db_path("corrupt-account-snapshot");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    storage
        .final_chain()
        .write_block_header_with_snapshots(1, H256::zero(), &[], &[], None, Some(&[0x01]))
        .unwrap();

    let err = match FinalChain::new(
        storage.clone(),
        0.into(),
        0,
        vec![],
        vec![],
        GenesisDposConfig::default(),
    ) {
        Ok(_) => panic!("corrupt account snapshot should reject startup"),
        Err(err) => err,
    };
    assert!(err.to_string().contains("account snapshot"));

    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn account_snapshot_round_trips_nonce_above_u256() {
    let address = [0xabu8; 20];
    let nonce = FinalChainNonce::from_bytes(&[0xff; 32]).unwrap().next();
    let account = Account {
        nonce: nonce.clone(),
        balance: rustaxa_types::FinalChainAccountBalance::zero_new(),
        storage_root_hash: [0; 32],
        code_hash: [0; 32],
        code_size: 0,
    };
    let encoded = encode_account_snapshot_rlp(&HashMap::from([(address, account)]));
    let decoded = decode_account_snapshot_rlp(&encoded).unwrap();
    assert_eq!(decoded.get(&address).unwrap().nonce, nonce);
    assert_eq!(decoded.get(&address).unwrap().nonce.to_bytes().len(), 33);
}

#[test]
fn account_snapshot_preserves_mixed_balance_encodings_and_rejects_corrupt_short_zero() {
    let mut fixed_bytes = [0; 32];
    fixed_bytes[31] = 7;
    let fixed = Account {
        balance: rustaxa_types::FinalChainAccountBalance::from_cpp_genesis_bytes(&fixed_bytes)
            .unwrap(),
        ..empty_account()
    };
    let minimal = Account {
        balance: rustaxa_types::FinalChainAccountBalance::new_account(U256::from(7)),
        ..empty_account()
    };
    let encoded =
        encode_account_snapshot_rlp(&HashMap::from([([1; 20], fixed), ([2; 20], minimal)]));
    let decoded = decode_account_snapshot_rlp(&encoded).unwrap();
    assert_eq!(decoded[&[1; 20]].balance.to_snapshot_bytes(), fixed_bytes);
    assert_eq!(decoded[&[2; 20]].balance.to_snapshot_bytes(), vec![7]);

    let mut corrupt = rlp::RlpStream::new_list(1);
    corrupt.begin_list(6);
    corrupt.append(&[3u8; 20].as_slice());
    corrupt.append(&Vec::<u8>::new());
    corrupt.append(&[0u8].as_slice());
    corrupt.append(&[0u8; 32].as_slice());
    corrupt.append(&[0u8; 32].as_slice());
    corrupt.append(&0u64);
    assert_eq!(
        decode_account_snapshot_rlp(&corrupt.out())
            .unwrap_err()
            .to_string(),
        "FINAL_CHAIN_ACCOUNT_BALANCE_SHORT_LEADING_ZERO"
    );
}

#[test]
fn account_snapshot_preserves_legacy_u64_nonce_bytes() {
    let address = [0xabu8; 20];
    for nonce in [0, 1, 127, 128, u64::MAX] {
        let account = Account {
            nonce: FinalChainNonce::from_u64(nonce),
            balance: rustaxa_types::FinalChainAccountBalance::from_snapshot_bytes(&[1, 2, 3])
                .unwrap(),
            storage_root_hash: [4; 32],
            code_hash: [5; 32],
            code_size: 6,
        };
        let encoded = encode_account_snapshot_rlp(&HashMap::from([(address, account)]));

        let mut legacy = RlpStream::new_list(1);
        legacy.begin_list(6);
        legacy.append(&address.as_slice());
        legacy.append(&nonce);
        legacy.append(&[1, 2, 3].as_slice());
        legacy.append(&[4; 32].as_slice());
        legacy.append(&[5; 32].as_slice());
        legacy.append(&6u64);

        assert_eq!(encoded, legacy.out().to_vec(), "nonce {nonce}");
    }
}
