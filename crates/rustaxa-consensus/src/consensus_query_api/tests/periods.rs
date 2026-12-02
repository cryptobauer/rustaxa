use super::*;

#[test]
fn query_api_reads_pbft_schedule_block_view_from_period_data() {
    let (path, storage) = test_storage("schedule_block_view");
    let api = ConsensusQueryApi::new(storage.clone());
    let signing_key = SigningKey::from_slice(&[9u8; 32]).unwrap();
    let pbft_block = signed_pbft_block_rlp(&signing_key);
    storage
        .period()
        .write(7, &period_data_rlp_with_dag_bundle(&pbft_block))
        .unwrap();

    let view = api.pbft_schedule_block_by_period(7).unwrap();

    assert!(view.found);
    assert_eq!(view.prev_block_hash, H256::from_low_u64_be(10));
    assert_eq!(view.dag_block_hash_as_pivot, H256::from_low_u64_be(11));
    assert_eq!(view.order_hash, H256::from_low_u64_be(12));
    assert_eq!(view.final_chain_hash, H256::from_low_u64_be(13));
    assert_eq!(view.period, 7);
    assert_eq!(view.timestamp, 99);
    assert_eq!(view.block_hash, keccak256(&pbft_block));
    assert_eq!(view.signature.as_bytes().len(), 65);
    assert_eq!(
        view.beneficiary,
        PbftBlockMetadata::try_from(SignedPbftBlockRlp::new(&pbft_block))
            .unwrap()
            .author
    );
    assert_eq!(
        view.reward_votes,
        vec![H256::from_low_u64_be(20), H256::from_low_u64_be(21)]
    );
    assert!(view.has_extra_data);
    assert_eq!(view.extra_data.major_version, 1);
    assert_eq!(view.extra_data.minor_version, 2);
    assert_eq!(view.extra_data.patch_version, 3);
    assert_eq!(view.extra_data.net_version, 4);
    assert_eq!(view.extra_data.node_implementation, "rustaxa-test");
    assert!(view.extra_data.has_pillar_block_hash);
    assert_eq!(
        view.extra_data.pillar_block_hash,
        H256::from_low_u64_be(55).0
    );
    assert!(view.dag_blocks_order.is_empty());

    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn query_api_reads_pbft_node_version_view_from_period_data() {
    let (path, storage) = test_storage("node_version_view");
    let api = ConsensusQueryApi::new(storage.clone());
    let signing_key = SigningKey::from_slice(&[9u8; 32]).unwrap();
    let pbft_block = signed_pbft_block_rlp(&signing_key);
    storage
        .period()
        .write(7, &period_data_rlp(&pbft_block))
        .unwrap();

    let view = api.pbft_node_version_by_period(7).unwrap();

    assert!(view.found);
    assert_eq!(
        view.beneficiary,
        PbftBlockMetadata::try_from(SignedPbftBlockRlp::new(&pbft_block))
            .unwrap()
            .author
            .0
    );
    assert_eq!(view.major_version, 1);
    assert_eq!(view.minor_version, 2);
    assert_eq!(view.patch_version, 3);

    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn query_api_reads_pillar_block_data_from_storage() {
    let (path, storage) = test_storage("pillar_block_data");
    let api = ConsensusQueryApi::new(storage.clone());
    let block = PillarBlock {
        period: 10,
        state_root: H256::from_low_u64_be(0x10),
        previous_pillar_block_hash: H256::from_low_u64_be(0x11),
        bridge_root: H256::from_low_u64_be(0x12),
        epoch: 13.into(),
        validator_vote_count_changes: vec![ValidatorVoteCountChange {
            address: H160::from([0x14; 20]),
            vote_count_change: -7,
        }],
    };
    let vote = PillarVote {
        period: 11,
        block_hash: block.hash(),
        signature: signature(0x21),
    };
    let votes_bundle_rlp =
        encode_optimized_pillar_votes_bundle_rlp(std::slice::from_ref(&vote)).unwrap();

    storage.pillar().write(10, &block.encode_rlp()).unwrap();
    assert!(api.pillar_block_data_by_period(10).unwrap().is_none());
    storage
        .period()
        .write(11, &period_data_with_pillar_votes_rlp(&[0xc0]))
        .unwrap();
    assert!(api.pillar_block_data_by_period(10).unwrap().is_none());
    for malformed_votes in [&[0xb8][..], &[0xc1, 0xb8]] {
        storage
            .period()
            .write(11, &period_data_with_pillar_votes_rlp(malformed_votes))
            .unwrap();
        assert!(api.pillar_block_data_by_period(10).is_err());
    }
    let mut empty_signatures = RlpStream::new_list(3);
    empty_signatures
        .append(&vote.block_hash)
        .append(&vote.period)
        .begin_list(0);
    storage
        .period()
        .write(
            11,
            &period_data_with_pillar_votes_rlp(&empty_signatures.out()),
        )
        .unwrap();
    let stored = api.pillar_block_data_by_period(10).unwrap().unwrap();
    assert_eq!(stored.pillar_block, block);
    assert!(stored.pillar_votes.is_empty());
    storage
        .period()
        .write(11, &period_data_with_pillar_votes_rlp(&votes_bundle_rlp))
        .unwrap();

    let data = api.pillar_block_data_by_period(10).unwrap().unwrap();
    assert_eq!(data.pillar_block, block);
    assert_eq!(data.pillar_votes, vec![vote]);
    assert!(api.pillar_block_data_by_period(12).unwrap().is_none());
    storage.pillar().write(10, &[0xc0]).unwrap();
    assert!(api.pillar_block_data_by_period(10).is_err());

    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn query_api_reads_pbft_cert_vote_rlp_view_from_period_data() {
    let (path, storage) = test_storage("pbft_cert_votes_by_period");
    let api = ConsensusQueryApi::new(storage.clone());
    let block_hash = H256::from_low_u64_be(42);
    let proof = vec![0x77; 80];
    let signature = vec![0x11; 65];
    let optimized_vote = optimized_vote_rlp(&proof, &signature);
    let vote_rlp = canonical_pbft_vote_rlp(12, 3, 3, block_hash, &proof, &signature);
    let period_data = period_data_with_cert_votes_rlp(
        block_hash,
        12,
        3,
        3,
        std::slice::from_ref(&optimized_vote),
    );
    storage.period().write(13, &period_data).unwrap();

    let view = api.pbft_previous_block_cert_votes_by_period(13).unwrap();
    assert!(view.found);
    assert_eq!(view.block_hash, block_hash.0);
    assert_eq!(view.period, 13);
    assert_eq!(view.certified_period, 12);
    assert_eq!(view.round, 3);
    assert_eq!(view.step, 3);
    assert_eq!(view.votes.len(), 1);
    assert_eq!(view.votes[0].vote_rlp, vote_rlp);
    assert_eq!(
        pbft_cert_votes_from_period_data_bytes(13, &period_data).unwrap(),
        vec![vote_rlp]
    );
    assert!(
        pbft_cert_votes_from_period_data_bytes(1, &period_data_rlp_with_dag_bundle(&[0xc0]))
            .unwrap()
            .is_empty()
    );
    assert!(
        !api.pbft_previous_block_cert_votes_by_period(14)
            .unwrap()
            .found
    );

    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
