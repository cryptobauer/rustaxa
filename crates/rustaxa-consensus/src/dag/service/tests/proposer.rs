//! Checks valid, absent and out-of-order proposer reports.

use super::*;

#[test]
fn dag_service_state_proposer_session_orders_the_happy_path() -> Result<()> {
    let path = temp_path("rustaxa_consensus_dag_service_proposer_happy_path");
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
        let session_id = begin_proposer_vdf_session(
            &mut runtime,
            proposer_sortition_params(),
            H256::from([0x31u8; 32]),
        )?;
        let waiting = runtime.proposer_session_poll_vdf(session_id);
        assert_eq!(waiting.action, DagProposerSessionAction::StartVdf);

        let sign = runtime.report_proposer_vdf_proof(
            session_id,
            DagProposerVdfProofReport {
                proof_ok: true,
                vdf_rlp: vec![0xC0],
            },
        )?;
        assert_eq!(sign.action, DagProposerSessionAction::SignBlock);
        assert_ne!(sign.signing_hash, H256::zero());

        let add = runtime.report_proposer_signing(
            session_id,
            DagProposerSigningReport {
                signature: sign_dag_hash(0x44, sign.signing_hash.into()),
            },
        )?;
        assert_eq!(add.action, DagProposerSessionAction::AddBlock);

        let complete = runtime.report_proposer_add_block(
            session_id,
            DagProposerAddBlockReport {
                accepted: true,
                duplicate: false,
                expired: false,
                missing_references: Vec::new(),
            },
        );
        assert_eq!(complete.status, DAG_PROPOSER_SESSION_STATUS_COMPLETE);
        assert_eq!(complete.action, DagProposerSessionAction::Complete);
        assert!(complete.return_value);
        assert!(complete.record_proposed_block);
        assert!(complete.update_retry_state);
        assert_eq!(complete.next_last_propose_level, 1);
        assert_eq!(complete.next_retry_count, 0);

        let retry = runtime
            .proposer_retry_states
            .get(&proposer_vrf_key())
            .expect("retry state should exist");
        assert_eq!(retry.last_propose_level, 1);
        assert_eq!(retry.retry_count, 0);
        assert_eq!(
            runtime.proposer_session_next(session_id).status,
            DAG_PROPOSER_SESSION_STATUS_INVALID_REPORT
        );
    }
    drop(service);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn dag_service_state_proposer_session_handles_missing_invalid_out_of_order_and_abort_idempotent()
-> Result<()> {
    let path = temp_path("rustaxa_consensus_dag_service_proposer_invalid_reports");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let service = DagService::restore(
        storage.clone(),
        DagServiceConfig {
            genesis_hash: H256::repeat_byte(1),
            dag_expiry_limit: 32,
            max_levels_per_period: 0,
        },
    )?;
    {
        let mut runtime = service.lock()?;
        let vrf_key = proposer_vrf_key();
        let missing = runtime.begin_proposer_session(
            proposer_begin_input(vrf_key),
            proposer_transaction_observation(),
        )?;
        let missing_next = runtime.proposer_session_next(missing);
        assert_eq!(missing_next.status, DAG_PROPOSER_SESSION_STATUS_COMPLETE);
        assert_eq!(
            missing_next.reason_code,
            crate::dag::DAG_PROPOSER_REASON_MISSING_PROPOSAL_PERIOD
        );

        ensure_period_mapping_for_frontier(&runtime);
        let invalid_id = runtime.begin_proposer_session(
            proposer_begin_input(vrf_key),
            proposer_transaction_observation(),
        )?;
        let invalid = runtime.apply_proposer_pack(invalid_id, false, Vec::new());
        assert!(invalid.is_err_and(|error| {
            error
                .to_string()
                .contains("DAG_PROPOSER_PACK_SESSION_WRONG_STAGE")
        }));
        assert!(runtime.abort_proposer_session(invalid_id));
        let step = match runtime.prepare_proposer_final_chain_facts(invalid_id) {
            DagProposerFinalChainFactsPreparation::Snapshot(_) => {
                anyhow::bail!("invalid report should invalidate the session")
            }
            DagProposerFinalChainFactsPreparation::Step(step) => *step,
        };
        assert_eq!(step.status, DAG_PROPOSER_SESSION_STATUS_INVALID_REPORT);

        let out_of_order_id = runtime.begin_proposer_session(
            proposer_begin_input(vrf_key),
            proposer_transaction_observation(),
        )?;
        apply_proposer_final_chain_facts(
            &mut runtime,
            out_of_order_id,
            vrf_key,
            proposer_sortition_params(),
        )
        .expect("facts should advance to packing");
        runtime
            .apply_proposer_pack(
                out_of_order_id,
                false,
                vec![TransactionPackingSelection {
                    hash: H256::from([9u8; 32]),
                    gas_used: 100,
                    transaction_rlp: vec![0x99],
                }],
            )
            .expect("pack should move to VDF");
        let out_of_order = runtime
            .report_proposer_signing(
                out_of_order_id,
                DagProposerSigningReport {
                    signature: vec![0; 65],
                },
            )
            .expect("out-of-order report should return terminal step");
        assert_eq!(
            out_of_order.status,
            DAG_PROPOSER_SESSION_STATUS_INVALID_REPORT
        );

        let duplicate_vdf_id = begin_proposer_vdf_session(
            &mut runtime,
            proposer_sortition_params(),
            H256::from([0x0au8; 32]),
        )?;
        let sign = runtime.report_proposer_vdf_proof(
            duplicate_vdf_id,
            DagProposerVdfProofReport {
                proof_ok: true,
                vdf_rlp: vec![0xC0],
            },
        )?;
        assert_eq!(sign.action, DagProposerSessionAction::SignBlock);
        let duplicate_vdf = runtime.report_proposer_vdf_proof(
            duplicate_vdf_id,
            DagProposerVdfProofReport {
                proof_ok: true,
                vdf_rlp: vec![0xC0],
            },
        )?;
        assert_eq!(
            duplicate_vdf.status,
            DAG_PROPOSER_SESSION_STATUS_INVALID_REPORT
        );

        let duplicate_signing_id = begin_proposer_vdf_session(
            &mut runtime,
            proposer_sortition_params(),
            H256::from([0x0bu8; 32]),
        )?;
        let sign = runtime.report_proposer_vdf_proof(
            duplicate_signing_id,
            DagProposerVdfProofReport {
                proof_ok: true,
                vdf_rlp: vec![0xC0],
            },
        )?;
        let signature = sign_dag_hash(0x44, sign.signing_hash.into());
        let add_block = runtime.report_proposer_signing(
            duplicate_signing_id,
            DagProposerSigningReport {
                signature: signature.clone(),
            },
        )?;
        assert_eq!(add_block.action, DagProposerSessionAction::AddBlock);
        let duplicate_signing = runtime.report_proposer_signing(
            duplicate_signing_id,
            DagProposerSigningReport { signature },
        )?;
        assert_eq!(
            duplicate_signing.status,
            DAG_PROPOSER_SESSION_STATUS_INVALID_REPORT
        );

        let aborted = runtime.begin_proposer_session(
            proposer_begin_input(vrf_key),
            proposer_transaction_observation(),
        )?;
        assert!(runtime.abort_proposer_session(aborted));
        assert!(!runtime.abort_proposer_session(aborted));
        assert!(!runtime.abort_proposer_session(u64::MAX));
        let _ = runtime.proposer_session_next(aborted).status;
    }
    drop(service);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}
