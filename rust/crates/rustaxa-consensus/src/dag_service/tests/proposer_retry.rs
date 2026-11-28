//! Checks stale proposer inputs, invalid proofs, signatures and cancellation.

use super::*;

#[test]
fn dag_service_state_proposer_session_tracks_stale_observation_before_and_after_vdf() -> Result<()>
{
    let path = temp_path("rustaxa_consensus_dag_service_proposer_stale_observation");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let service = DagService::restore(
        storage.clone(),
        DagServiceConfig {
            genesis_hash: H256::repeat_byte(1),
            dag_expiry_limit: 32,
            max_levels_per_period: 100,
        },
    )?;
    {
        let mut runtime = service.lock()?;
        let vrf_key = proposer_vrf_key();
        ensure_period_mapping_for_frontier(&runtime);
        let before_id = runtime.begin_proposer_session(
            proposer_begin_input(vrf_key),
            proposer_transaction_observation(),
        )?;
        assert_eq!(
            runtime.proposer_session_next(before_id).action,
            DagProposerSessionAction::CollectFinalChainFacts
        );
        runtime.state.add_block(DagManagerBlock {
            hash: H256::from([2u8; 32]),
            pivot: H256::from([1u8; 32]),
            tips: Vec::new(),
            level: 2,
            difficulty: 100,
        })?;
        let stale = apply_proposer_final_chain_facts(
            &mut runtime,
            before_id,
            proposer_vrf_key(),
            proposer_sortition_params(),
        )?;
        assert_eq!(stale.status, DAG_PROPOSER_SESSION_STATUS_COMPLETE);
        assert_eq!(
            stale.reason_code,
            crate::dag::DAG_PROPOSER_REASON_STALE_OBSERVATION
        );
        assert_eq!(stale.error_code, "DAG_PROPOSER_SESSION_STALE_OBSERVATION");
        assert!(!runtime.proposer_retry_states.contains_key(&vrf_key));

        let after_id = begin_proposer_vdf_session(
            &mut runtime,
            proposer_sortition_params(),
            H256::from([0x22u8; 32]),
        )?;
        runtime.state.add_block(DagManagerBlock {
            hash: H256::from([3u8; 32]),
            pivot: H256::from([1u8; 32]),
            tips: Vec::new(),
            level: 4,
            difficulty: 90,
        })?;
        let stale = runtime.report_proposer_vdf_proof(
            after_id,
            DagProposerVdfProofReport {
                proof_ok: true,
                vdf_rlp: vec![0xC0],
            },
        )?;
        assert_eq!(stale.status, DAG_PROPOSER_SESSION_STATUS_COMPLETE);
        assert_eq!(
            stale.reason_code,
            crate::dag::DAG_PROPOSER_REASON_STALE_OBSERVATION
        );
        assert!(!stale.update_retry_state);
        let retry = runtime
            .proposer_retry_states
            .get(&vrf_key)
            .expect("retry state should persist");
        assert_eq!(retry.last_propose_level, 0);
        assert_eq!(retry.retry_count, 0);
    }
    drop(service);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn dag_service_state_proposer_session_rejects_bad_signatures_and_corrupt_tips() -> Result<()> {
    let path = temp_path("rustaxa_consensus_dag_service_proposer_bad_signatures");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let service = DagService::restore(
        storage.clone(),
        DagServiceConfig {
            genesis_hash: H256::repeat_byte(1),
            dag_expiry_limit: 32,
            max_levels_per_period: 100,
        },
    )?;
    {
        let mut runtime = service.lock()?;
        let malformed_id = begin_proposer_vdf_session(
            &mut runtime,
            proposer_sortition_params(),
            H256::from([0x30u8; 32]),
        )?;
        let _malformed_step = runtime.report_proposer_vdf_proof(
            malformed_id,
            DagProposerVdfProofReport {
                proof_ok: true,
                vdf_rlp: vec![0xC0],
            },
        )?;
        let malformed = runtime
            .report_proposer_signing(
                malformed_id,
                DagProposerSigningReport {
                    signature: vec![0; 65],
                },
            )
            .expect_err("malformed signature should fail");
        assert!(
            malformed
                .to_string()
                .contains("DAG_PROPOSER_SIGNATURE_RECOVERY")
        );
        assert!(!runtime.proposer_sessions.contains_key(&malformed_id));

        let wrong_key_id = begin_proposer_vdf_session(
            &mut runtime,
            proposer_sortition_params(),
            H256::from([0x31u8; 32]),
        )?;
        let signing = runtime.report_proposer_vdf_proof(
            wrong_key_id,
            DagProposerVdfProofReport {
                proof_ok: true,
                vdf_rlp: vec![0xC0],
            },
        )?;
        let wrong_key = runtime
            .report_proposer_signing(
                wrong_key_id,
                DagProposerSigningReport {
                    signature: sign_dag_hash(0x45, signing.signing_hash.into()),
                },
            )
            .expect_err("wrong-key signature should be rejected");
        assert!(
            wrong_key
                .to_string()
                .contains("DAG_PROPOSER_SIGNATURE_PROPOSER_MISMATCH")
        );
        assert!(!runtime.proposer_sessions.contains_key(&wrong_key_id));
    }
    {
        let mut runtime = service.lock()?;
        let vrf_key = proposer_vrf_key();
        ensure_period_mapping_for_frontier(&runtime);
        add_frontier_blocks(&mut runtime)?;
        let tip_session_id = begin_proposer_vdf_session(
            &mut runtime,
            proposer_sortition_params(),
            H256::from([0x40u8; 32]),
        )?;
        let tip = runtime
            .state
            .proposer_frontier_facts()
            .frontier
            .tips
            .first()
            .cloned()
            .expect("frontier should expose a tip for tip storage checks");
        runtime.storage.dag().write(tip, 2, 0, &[0x80])?;
        let corrupt = runtime.report_proposer_vdf_proof(
            tip_session_id,
            DagProposerVdfProofReport {
                proof_ok: true,
                vdf_rlp: vec![0xC0],
            },
        );
        assert!(
            corrupt.is_err(),
            "corrupt tip storage should reject signing intent preparation"
        );
        assert!(!runtime.proposer_sessions.contains_key(&tip_session_id));
        let retry = runtime
            .proposer_retry_states
            .get(&vrf_key)
            .expect("retry state should be initialized before signing");
        assert_eq!(retry.last_propose_level, 0);
        assert_eq!(retry.retry_count, 0);
        assert_eq!(retry.max_retry_count, 20);
    }
    drop(service);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn dag_service_state_proposer_session_vdf_cancel_and_stale_resume() -> Result<()> {
    let path = temp_path("rustaxa_consensus_dag_service_proposer_vdf_cancel_resume");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let service = DagService::restore(
        storage.clone(),
        DagServiceConfig {
            genesis_hash: H256::repeat_byte(1),
            dag_expiry_limit: 32,
            max_levels_per_period: 100,
        },
    )?;
    {
        let mut runtime = service.lock()?;
        let cancel_id = begin_proposer_vdf_session(
            &mut runtime,
            proposer_sortition_params(),
            H256::from([0x50u8; 32]),
        )?;
        let lowered_minimum = runtime
            .proposer_sessions
            .get(&cancel_id)
            .expect("cancel session should exist")
            .attempt
            .vdf_difficulty
            .saturating_sub(1);
        runtime
            .proposer_sessions
            .get_mut(&cancel_id)
            .expect("cancel session should remain")
            .minimum_vdf_difficulty = lowered_minimum;
        runtime.state.add_block(DagManagerBlock {
            hash: H256::from([5u8; 32]),
            pivot: H256::from([1u8; 32]),
            tips: Vec::new(),
            level: 3,
            difficulty: 100,
        })?;
        let cancel = runtime.proposer_session_poll_vdf(cancel_id);
        assert_eq!(cancel.status, DAG_PROPOSER_SESSION_STATUS_COMPLETE);
        assert_eq!(cancel.action, DagProposerSessionAction::CancelVdf);

        let resume_level = runtime.state.proposer_frontier_facts().propose_level;
        runtime.proposer_retry_states.insert(
            proposer_vrf_key(),
            DagProposerRetryState {
                last_propose_level: resume_level,
                retry_count: 20,
                max_retry_count: 20,
            },
        );
        let resume_id = begin_proposer_vdf_session(
            &mut runtime,
            proposer_sortition_params_stale(),
            H256::from([0x51u8; 32]),
        )?;
        let sleep = runtime.report_proposer_vdf_proof(
            resume_id,
            DagProposerVdfProofReport {
                proof_ok: true,
                vdf_rlp: vec![0xC0],
            },
        )?;
        assert_eq!(sleep.action, DagProposerSessionAction::StaleProofSleep);

        runtime.state.add_block(DagManagerBlock {
            hash: H256::from([6u8; 32]),
            pivot: H256::from([1u8; 32]),
            tips: Vec::new(),
            level: 4,
            difficulty: 120,
        })?;
        let resumed = runtime.resume_proposer_stale_proof(resume_id)?;
        assert_eq!(resumed.status, DAG_PROPOSER_SESSION_STATUS_COMPLETE);
        assert_eq!(resumed.action, DagProposerSessionAction::Complete);
        assert_eq!(
            resumed.reason_code,
            crate::dag::DAG_PROPOSER_REASON_STALE_OBSERVATION
        );
        assert!(!resumed.update_retry_state);
        assert!(!runtime.proposer_sessions.contains_key(&resume_id));
    }
    drop(service);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}
