use super::*;

#[test]
fn public_submission_decodes_admits_observes_and_deduplicates() {
    let path = temp_path("consensus_application_public_submission");
    let root = bootstrap(path.clone())
        .bootstrap()
        .expect("root bootstraps");
    let (rlp, sender) = signed_public_transaction();

    let first = root
        .ingress
        .submit_public_transaction(
            public_submission_request(rlp.clone()),
            public_account_facts(sender),
        )
        .expect("first submission");
    assert!(first.accepted);
    assert!(first.transaction_observed);
    // C++ Transaction::getHash() for the signed_public_transaction fixture.
    assert_eq!(
        first.transaction_hash,
        "04c2b81e092eac90d027954bc430203b19ee34037e9412b351833803bfb9906d"
            .parse::<H256>()
            .unwrap()
    );
    assert_eq!(
        root.consensus_query_api_for_bridge()
            .transaction_pool_status()
            .unwrap()
            .queue_size,
        1
    );

    let duplicate = root
        .ingress
        .submit_public_transaction(public_submission_request(rlp), public_account_facts(sender))
        .expect("duplicate report");
    assert_eq!(duplicate.transaction_hash, first.transaction_hash);
    assert!(!duplicate.accepted);
    assert!(!duplicate.transaction_observed);
    assert!(duplicate.message.contains("already in transactions pool"));

    drop(root);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn public_submission_failure_does_not_publish_queue_state() {
    let path = temp_path("consensus_application_public_submission_failure");
    let root = bootstrap(path.clone())
        .bootstrap()
        .expect("root bootstraps");
    let (rlp, sender) = signed_public_transaction();
    let mut mismatched = public_account_facts(sender);
    mismatched.sender[0] ^= 1;

    let error = root
        .ingress
        .submit_public_transaction(public_submission_request(rlp), mismatched)
        .expect_err("mismatched facts reject");
    assert!(
        error
            .to_string()
            .contains("PUBLIC_TRANSACTION_FINAL_CHAIN_SENDER_MISMATCH")
    );
    assert_eq!(
        root.consensus_query_api_for_bridge()
            .transaction_pool_status()
            .unwrap()
            .queue_size,
        0
    );

    drop(root);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn native_public_submission_rejects_a_stale_or_future_head_before_account_admission() {
    let path = temp_path("consensus_application_public_submission_head_mismatch");
    let root = bootstrap(path.clone())
        .bootstrap()
        .expect("root bootstraps");
    let (rlp, _) = signed_public_transaction();
    let mut request = public_submission_request(rlp);
    request.last_block_number = 1;

    let error = root
        .ingress
        .submit_transaction_at_head(request)
        .expect_err("head mismatch rejects before account facts can be mixed");
    assert!(
        error
            .to_string()
            .contains("PUBLIC_TRANSACTION_ACCOUNT_FACTS_HEAD_MISMATCH")
    );
    assert_eq!(
        root.consensus_query_api_for_bridge()
            .transaction_pool_status()
            .unwrap()
            .queue_size,
        0
    );

    drop(root);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn public_submission_restart_does_not_restore_ephemeral_queue() {
    let path = temp_path("consensus_application_public_submission_restart");
    let root = bootstrap(path.clone())
        .bootstrap()
        .expect("root bootstraps");
    let (rlp, sender) = signed_public_transaction();
    root.ingress
        .submit_public_transaction(
            public_submission_request(rlp.clone()),
            public_account_facts(sender),
        )
        .expect("submission");
    drop(root);

    let restarted = bootstrap(path.clone()).bootstrap().expect("root restarts");
    let status = restarted
        .consensus_query_api_for_bridge()
        .transaction_pool_status()
        .expect("pool status");
    assert_eq!(status.queue_size, 0);
    let replay = restarted
        .ingress
        .submit_public_transaction(public_submission_request(rlp), public_account_facts(sender))
        .expect("replay after restart");
    assert!(replay.accepted);
    assert!(replay.transaction_observed);

    drop(restarted);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn historical_public_and_packet_admission_follow_the_finalized_cornus_boundary() -> Result<()> {
    let path = temp_path("historical_transaction_cornus");
    let (first, sender) = signed_public_transaction_with_gas(20_998);
    let (second, _) = signed_public_transaction_with_gas(20_999);
    let mut config = bootstrap(path.clone());
    config.consensus.pbft.network_identity.chain_id = 2_999;
    config.consensus.pbft.cornus_activation_period = 1;
    config.final_chain.genesis_accounts.push(GenesisAccount {
        address: sender,
        balance: rustaxa_types::FinalChainAccountBalance::new_account(U256::from(1_000_000)),
    });
    let root = config.bootstrap()?;
    let mut packet_head = None;
    let first = root
        .ingress
        .submit_packet_member_at_head(first, &mut packet_head)?;
    assert_eq!(packet_head, Some(0));
    assert!(first.accepted && first.transaction_observed);

    let reference = include_bytes!("../../../tests/fixtures/finalization_order/cpp-period.rlp");
    let block = Rlp::new(reference).at(0)?.as_raw().to_vec();
    root.final_chain.finalize_block(block, vec![], vec![])?;
    let changed = root
        .ingress
        .submit_packet_member_at_head(second.clone(), &mut packet_head)
        .unwrap_err();
    assert_eq!(
        changed.to_string(),
        "PUBLIC_TRANSACTION_ACCOUNT_FACTS_HEAD_MISMATCH"
    );
    let second_report = root.submit_public_transaction_from_native_state(second.clone())?;
    assert_eq!(second_report.message, "intrinsic gas too low");
    assert!(!second_report.accepted && !second_report.transaction_observed);

    let mut packet = RlpStream::new_list(2);
    packet.begin_list(1).append_raw(&second, 1).begin_list(0);
    let received = root.network_api.ingest_transaction_packet(
        crate::NetworkTransactionPacketContext {
            transport_lane: 0,
            peer_id: [7; 64],
            source_payload_id: 1,
        },
        &packet.out(),
    )?;
    assert_eq!(received.transactions.len(), 1);
    assert_eq!(received.transactions[0].submission, second_report);
    assert!(!received.transactions[0].observe_transaction);
    drop(root);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn invalid_transaction_input_and_empty_packets_do_not_read_finalized_head() -> Result<()> {
    let path = temp_path("transaction_decode_precedes_head");
    let root = bootstrap(path.clone()).bootstrap()?;
    let mut batch = root.storage.create_write_batch();
    root.storage.batch_put_raw(
        &mut batch,
        rustaxa_storage::Column::FinalChainMeta,
        &FinalChain::DB_META_LAST_NUMBER.to_le_bytes(),
        &[0xff],
    )?;
    root.storage.commit_write_batch_with_sync(batch, false)?;
    let head_error = root
        .final_chain
        .last_block_number_typed()
        .unwrap_err()
        .to_string();

    let context = crate::NetworkTransactionPacketContext {
        transport_lane: 0,
        peer_id: [7; 64],
        source_payload_id: 1,
    };
    let malformed = root
        .network_api
        .ingest_transaction_packet(context.clone(), &[0xc0])?;
    assert_eq!(
        malformed.decision.error_code,
        "NETWORK_TRANSACTION_PACKET_MALFORMED"
    );
    let empty = root
        .network_api
        .ingest_transaction_packet(context.clone(), &[0xc2, 0xc0, 0xc0])?;
    assert!(empty.decision.payload_accepted);
    assert!(empty.transactions.is_empty());
    let decode_error = root
        .submit_public_transaction_from_native_state(vec![0xc0])
        .unwrap_err();
    assert_eq!(decode_error.to_string(), "PUBLIC_TRANSACTION_DECODE_FAILED");
    let member_error = root
        .network_api
        .ingest_transaction_packet(context, &[0xc3, 0xc1, 0xc0, 0xc0])
        .unwrap_err();
    assert_eq!(member_error.to_string(), "PUBLIC_TRANSACTION_DECODE_FAILED");
    let (signed, _) = signed_public_transaction();
    let valid_error = root
        .submit_public_transaction_from_native_state(signed)
        .unwrap_err();
    assert_eq!(valid_error.to_string(), head_error);
    drop(root);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn historical_submission_rejects_account_nonce_above_u256_before_queue_mutation() -> Result<()> {
    let path = temp_path("historical_transaction_wide_nonce");
    let (signed, sender) = signed_public_transaction();
    let root = bootstrap(path.clone()).bootstrap()?;
    root.final_chain
        .verify_or_initialize_concrete_state_pairing(
            crate::concrete_state_projection::FinalChainConcreteIdentity {
                policy_version: 1,
                database_id: [7; 32],
                chain_id: root.final_chain.concrete_chain_identity()?,
            },
        )?;
    let reference = include_bytes!("../../../tests/fixtures/finalization_order/cpp-period.rlp");
    let block = Rlp::new(reference).at(0)?.as_raw().to_vec();
    root.final_chain.finalize_block(block, vec![], vec![])?;
    let stored = root.storage.final_chain();
    let mut snapshot = RlpStream::new_list(1);
    snapshot
        .begin_list(6)
        .append(&sender.as_slice())
        .append(&[1u8; 33].as_slice())
        .append(&1_000_000u64)
        .append(&[0u8; 32].as_slice())
        .append(&[0u8; 32].as_slice())
        .append(&0u64);
    stored.write_block_header_with_snapshots(
        1,
        H256::from_slice(&stored.block_hash_by_number(1)?.unwrap()),
        &stored.block_header_raw(1)?.unwrap(),
        &[0xc0],
        None,
        Some(&snapshot.out()),
    )?;
    drop(root);
    let root = bootstrap(path.clone()).bootstrap()?;
    let error = root
        .submit_public_transaction_from_native_state(signed)
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "PRODUCTION_ACCOUNT_ADMISSION_WIDTH_UNAVAILABLE"
    );
    assert_eq!(
        root.consensus_query_api_for_bridge()
            .transaction_pool_status()?
            .queue_size,
        0
    );
    drop(root);
    std::fs::remove_dir_all(path)?;
    Ok(())
}
