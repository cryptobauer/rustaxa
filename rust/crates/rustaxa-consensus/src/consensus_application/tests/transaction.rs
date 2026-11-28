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
        .submit_public_transaction_from_native_state(request)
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
