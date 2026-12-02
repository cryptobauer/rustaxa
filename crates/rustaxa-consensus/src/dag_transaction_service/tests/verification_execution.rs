//! Checks stale authorization, VDF fingerprints and gas cursor rejection.

use super::*;

#[test]
fn verify_block_authorization_stale_snapshot_rejects_and_preserves_replacement() -> Result<()> {
    let path = unique_temp_dir("rustaxa_consensus_dag_transaction_verify_authorization_snapshot");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let root = DagTransactionService::restore(storage.clone(), service_config())?;
    let envelope = insert_verify_transaction(
        &root,
        &SigningKey::from_slice(&[0x22; 32]).expect("valid test signing key"),
    )?;
    root.begin_verify_block_session(DagVerifyBlockSessionInput {
        block_hash: keccak256(&[2_u8]).to_fixed_bytes(),
        block_level: 1,
        pivot: [1; 32],
        tips: Vec::new(),
        block_transaction_hashes: vec![envelope.hash],
        supplied_transaction_hashes: vec![envelope.hash],
        block_rlp: Vec::new(),
    })?;
    let plan = root.prepare_verify_block_transactions()?;
    let authorization =
        root.complete_verify_block_transactions(DagVerifyBlockTransactionCompletionReport {
            cursor_id: plan.cursor_id,
            proposal_period: plan.proposal_period,
            account_nonce_facts: Vec::new(),
        })?;
    assert_eq!(authorization.action, 2);

    let request = {
        let dag = root.lock_dag()?;
        let session = dag
            .verify_block_session
            .as_ref()
            .expect("verification session must be active for authorization snapshot");
        let proposal_period = session.proposal_period;
        let snapshot = DagVerifyBlockAuthorizationSnapshot {
            cursor_id: session.cursor_id,
            fingerprint: session.fingerprint,
            generation: session.generation,
            proposal_period: session.proposal_period,
            block_rlp: session.block_rlp.clone(),
        };
        DagVerifyBlockAuthorizationRequest {
            snapshot,
            proposal_period,
            sender: H160::repeat_byte(0x33),
        }
    };
    root.begin_verify_block_session(DagVerifyBlockSessionInput {
        block_hash: keccak256(&[3_u8]).to_fixed_bytes(),
        block_level: 1,
        pivot: [1; 32],
        tips: Vec::new(),
        block_transaction_hashes: vec![],
        supplied_transaction_hashes: vec![],
        block_rlp: Vec::new(),
    })?;
    let stale = root
        .complete_verify_block_authorization(
            &request,
            crate::dag::DagDposAuthorizationFacts {
                vrf_key: None,
                vrf_key_found: false,
                sender_eligible_vote_count: 0,
                vdf_sortition_max_vote_count: 0,
                eligibility_status: crate::dag::DAG_VERIFY_DPOS_STATUS_NOT_CHECKED,
            },
        )
        .expect_err("replacement session must mismatch stale authorization request");
    assert!(
        stale
            .to_string()
            .contains("DAG_VERIFY_SESSION_AUTHORIZATION_CURSOR_MISMATCH")
    );
    let replacement = root.next_verify_block_session()?;
    assert_eq!(replacement.status, 0);
    assert_eq!(replacement.action, 1);

    drop(root);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn verify_block_vdf_mismatch_fingerprint_rejects_without_advancing() -> Result<()> {
    let path = unique_temp_dir("rustaxa_consensus_dag_transaction_verify_vdf_mismatch");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let root = DagTransactionService::restore(storage.clone(), service_config())?;
    {
        let mut dag = root.lock_dag()?;
        dag.verify_block_session = Some(DagVerifyBlockSession {
            cursor_id: 1,
            fingerprint: [0x11; 32],
            generation: 1,
            action: DagVerifyBlockSessionAction::VdfSortition {
                vote_count: 4,
                max_vote_count: 4,
                vrf_public_key: [0x22; 32],
            },
            tips: Vec::new(),
            proposal_period: 0,
            block_rlp: Vec::new(),
            expected_transactions: 0,
            reject_code: 0,
            sender_eligible_vote_count: 0,
            vdf_sortition_max_vote_count: 4,
            eligibility_status: crate::dag::DAG_VERIFY_DPOS_STATUS_NOT_CHECKED,
            error_code: String::new(),
        });
    }

    let mismatch = root
        .verify_block_vdf(DagVerifyBlockVdfRequest {
            cursor_id: 1,
            block_rlp: vec![0x99],
            block_level: 1,
            proposal_period_hash: H256::zero(),
        })
        .expect_err("fingerprint mismatch must fail before completion");
    assert!(
        mismatch
            .to_string()
            .contains("DAG_VERIFY_SESSION_VDF_REQUEST_FINGERPRINT_MISMATCH")
    );
    let step = root.next_verify_block_session()?;
    assert!(!step.complete);
    assert_eq!(step.action, 3);

    drop(root);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn verify_block_gas_wrong_stage_returns_invalid_report_and_leaves_session() -> Result<()> {
    let path = unique_temp_dir("rustaxa_consensus_dag_transaction_verify_wrong_stage_gas");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let root = DagTransactionService::restore(storage.clone(), service_config())?;
    root.begin_verify_block_session(DagVerifyBlockSessionInput {
        block_hash: keccak256(&[4_u8]).to_fixed_bytes(),
        block_level: 1,
        pivot: [1; 32],
        tips: Vec::new(),
        block_transaction_hashes: Vec::new(),
        supplied_transaction_hashes: Vec::new(),
        block_rlp: Vec::new(),
    })?;
    let step = root
        .report_verify_block_gas(DagVerifyBlockGasReport {
            block_gas_estimation: 0,
            estimated_transactions_weight: 0,
            dag_gas_limit: 0,
            pbft_gas_limit: 0,
        })
        .expect("wrong-stage gas report should return explicit invalid step");
    assert!(step.complete);
    assert_eq!(step.status, 2);
    let query = root.next_verify_block_session()?;
    assert!(query.complete);

    drop(root);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn final_chain_composed_verify_authorization_owns_query_and_cleanup() -> Result<()> {
    let path = unique_temp_dir("rustaxa_consensus_dag_verify_final_chain_composition");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let root = DagTransactionService::restore(storage.clone(), service_config())?;
    let final_chain = final_chain_with_proposer(storage.clone(), proposer_address());

    let authorization = begin_verify_authorization(&root, signed_dag_block(0x44))?;
    assert_eq!(authorization.action, 2);
    let vdf = root.report_verify_block_authorization_with_final_chain(&final_chain)?;
    assert_eq!(vdf.action, 3);
    assert_eq!(vdf.vote_count, 10);
    assert_eq!(vdf.max_vote_count, 30);

    begin_verify_authorization(&root, signed_dag_block(0x45))?;
    let missing_key = root.report_verify_block_authorization_with_final_chain(&final_chain)?;
    assert!(missing_key.complete);
    assert_eq!(
        missing_key.reject_code,
        DAG_VERIFY_REJECT_FAILED_VDF_VERIFICATION
    );

    storage.dag().write_proposal_period_at_level(1, 1)?;
    begin_verify_authorization(&root, signed_dag_block(0x44))?;
    let unavailable = root.report_verify_block_authorization_with_final_chain(&final_chain)?;
    assert!(unavailable.complete);
    assert_eq!(unavailable.reject_code, DAG_VERIFY_REJECT_FUTURE_BLOCK);

    begin_verify_authorization(&root, vec![0x80])?;
    let decode_error = root
        .report_verify_block_authorization_with_final_chain(&final_chain)
        .expect_err("malformed retained block bytes must fail and clean the cursor");
    assert!(
        decode_error
            .to_string()
            .contains("DAG_VERIFY_SESSION_AUTHORIZATION_BLOCK_DECODE")
    );
    assert!(
        root.next_verify_block_session()?
            .error_code
            .contains("DAG_VERIFY_SESSION_NOT_STARTED")
    );

    drop(final_chain);
    drop(root);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn final_chain_composed_verify_authorization_preserves_stale_replacement() -> Result<()> {
    let path = unique_temp_dir("rustaxa_consensus_dag_verify_final_chain_stale");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let root = DagTransactionService::restore(storage.clone(), service_config())?;
    let final_chain = final_chain_with_proposer(storage.clone(), proposer_address());

    root.begin_verify_block_session(DagVerifyBlockSessionInput {
        block_hash: [0; 32],
        block_level: 1,
        pivot: [1; 32],
        tips: Vec::new(),
        block_transaction_hashes: Vec::new(),
        supplied_transaction_hashes: Vec::new(),
        block_rlp: signed_dag_block(0x44),
    })?;
    let wrong_stage = root.report_verify_block_authorization_with_final_chain(&final_chain)?;
    assert_eq!(wrong_stage.status, 2);
    assert!(
        wrong_stage
            .error_code
            .contains("DAG_VERIFY_SESSION_UNEXPECTED_AUTHORIZATION_REPORT")
    );

    begin_verify_authorization(&root, signed_dag_block(0x44))?;
    let stale = root
        .report_verify_block_authorization_with_final_chain_hook(&final_chain, || {
            root.begin_verify_block_session(DagVerifyBlockSessionInput {
                block_hash: [9; 32],
                block_level: 1,
                pivot: [1; 32],
                tips: Vec::new(),
                block_transaction_hashes: Vec::new(),
                supplied_transaction_hashes: Vec::new(),
                block_rlp: signed_dag_block(0x45),
            })
            .expect("replacement cursor opens while FinalChain query is unlocked");
        })
        .expect_err("stale authorization facts must not advance a replacement cursor");
    assert!(
        stale
            .to_string()
            .contains("DAG_VERIFY_SESSION_AUTHORIZATION_CURSOR_MISMATCH")
    );
    assert_eq!(root.next_verify_block_session()?.action, 1);

    drop(final_chain);
    drop(root);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn native_root_vdf_owns_historical_invalid_and_wrong_stage_paths() -> Result<()> {
    let path = unique_temp_dir("rustaxa_consensus_dag_native_root_vdf");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let root = DagTransactionService::restore(storage.clone(), service_config())?;
    let final_chain = final_chain_with_proposer(storage.clone(), proposer_address());
    let proposal_period_hash = H256::repeat_byte(0x91);
    let mut valid = valid_vdf_request(1_234, proposal_period_hash);
    let vdf = begin_verify_vdf(&root, &final_chain, valid.block_rlp.clone())?;
    assert_eq!(vdf.action, 3);
    valid.cursor_id = vdf.cursor_id;
    storage.metadata().write_sortition_params_change(
        vdf.proposal_period,
        &SortitionParamsChange {
            period: vdf.proposal_period,
            interval_efficiency: 5_000,
            threshold_upper: 1_234,
        }
        .to_rlp_bytes(),
    )?;
    assert_eq!(
        root.lock_sortition()?.current_params().vrf.threshold_upper,
        0x100
    );
    let gas = root.verify_block_vdf(valid)?;
    assert_eq!(gas.action, 4);
    assert_eq!(gas.cursor_id, vdf.cursor_id);

    let malformed_block = signed_vdf_test_block(vec![0x80]);
    let malformed = begin_verify_vdf(&root, &final_chain, malformed_block.clone())?;
    let invalid = root.verify_block_vdf(DagVerifyBlockVdfRequest {
        cursor_id: malformed.cursor_id,
        block_rlp: malformed_block,
        block_level: 1,
        proposal_period_hash: H256::repeat_byte(0x92),
    })?;
    assert!(invalid.complete);
    assert_eq!(
        invalid.reject_code,
        DAG_VERIFY_REJECT_FAILED_VDF_VERIFICATION
    );

    let wrong_request = valid_vdf_request(0x100, H256::repeat_byte(0x93));
    root.begin_verify_block_session(DagVerifyBlockSessionInput {
        block_hash: keccak256(&wrong_request.block_rlp).to_fixed_bytes(),
        block_level: 1,
        pivot: [1; 32],
        tips: Vec::new(),
        block_transaction_hashes: Vec::new(),
        supplied_transaction_hashes: Vec::new(),
        block_rlp: wrong_request.block_rlp.clone(),
    })?;
    let cursor = root.next_verify_block_session()?.cursor_id;
    let wrong_stage = root
        .verify_block_vdf(DagVerifyBlockVdfRequest {
            cursor_id: cursor,
            ..wrong_request
        })
        .expect_err("wrong-stage VDF report must not advance the verifier cursor");
    assert!(
        wrong_stage
            .to_string()
            .contains("DAG_VERIFY_SESSION_UNEXPECTED_VDF_ACTION")
    );
    assert_eq!(root.next_verify_block_session()?.action, 1);

    drop(final_chain);
    drop(root);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}
