//! Checks verification facts, guarded VDF and gas stages.

use super::*;

#[test]
fn verify_block_session_orders_live_queries_then_gas() -> Result<()> {
    let path = temp_path("rustaxa_consensus_dag_service_verify_session");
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
        begin_verify_block_session_with_mapping(
            &mut runtime,
            7,
            5,
            Vec::new(),
            vec![H256::from([2u8; 32]), H256::from([3u8; 32])],
            vec![H256::from([3u8; 32])],
        )?;
        let initial = runtime.verify_block_session_next();
        assert_eq!(initial.status, DAG_VERIFY_SESSION_STATUS_ACTIVE);
        assert_eq!(initial.action, DAG_VERIFY_SESSION_ACTION_TRANSACTION_QUERY);
        assert_eq!(initial.proposal_period, 7);

        let query = runtime.verify_block_transaction_query()?;
        assert_eq!(query.hashes, vec![H256::from([2u8; 32])]);

        let authorization = runtime.verify_block_session_apply_transaction_resolution(2);
        assert_eq!(
            authorization.action,
            DAG_VERIFY_SESSION_ACTION_AUTHORIZATION_FACTS
        );
        let snapshot = match runtime.prepare_verify_block_authorization() {
            DagVerifyBlockAuthorizationPreparation::Snapshot(snapshot) => snapshot,
            DagVerifyBlockAuthorizationPreparation::Step(_) => {
                anyhow::bail!("authorization step must be requested after tx resolution")
            }
        };
        let vdf_step = runtime.apply_verify_block_authorization(
            &snapshot,
            DagDposAuthorizationFacts {
                vrf_key: Some([0x44; 32]),
                vrf_key_found: true,
                sender_eligible_vote_count: 11,
                vdf_sortition_max_vote_count: 33,
                eligibility_status: crate::dag::DAG_VERIFY_DPOS_STATUS_ELIGIBLE,
            },
        )?;
        assert_eq!(vdf_step.action, DAG_VERIFY_SESSION_ACTION_VDF_SORTITION);
        let vdf_snapshot = runtime.snapshot_verify_block_vdf(vdf_step.cursor_id)?;
        let gas_step = runtime
            .complete_verify_block_vdf(&vdf_snapshot, crate::dag::DAG_VERIFY_VDF_STATUS_VALID)?;
        assert_eq!(gas_step.action, DAG_VERIFY_SESSION_ACTION_GAS);

        let complete = runtime.verify_block_session_report_gas(DagVerifyBlockGasReport {
            block_gas_estimation: 10,
            estimated_transactions_weight: 10,
            dag_gas_limit: 20,
            pbft_gas_limit: 100,
        })?;
        assert!(complete.complete);
        assert_eq!(complete.status, DAG_VERIFY_SESSION_STATUS_COMPLETE);
        assert_eq!(complete.reject_code, 0);

        begin_verify_block_session_with_mapping(
            &mut runtime,
            7,
            5,
            Vec::new(),
            vec![H256::from([4u8; 32])],
            Vec::new(),
        )?;
        let missing = runtime.verify_block_session_apply_transaction_resolution(0);
        assert!(missing.complete);
        assert_eq!(
            missing.reject_code,
            crate::dag::DAG_VERIFY_REJECT_MISSING_TRANSACTION
        );
    }
    drop(service);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn verify_block_vdf_stale_snapshot_preserves_replacement_cursor() -> Result<()> {
    let path = temp_path("rustaxa_consensus_dag_service_verify_vdf_stale_snapshot");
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
        begin_verify_block_session_with_mapping(
            &mut runtime,
            7,
            5,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        )?;
        let authorization = runtime.verify_block_session_apply_transaction_resolution(0);
        assert_eq!(
            authorization.action,
            DAG_VERIFY_SESSION_ACTION_AUTHORIZATION_FACTS
        );
        let authorization_snapshot = match runtime.prepare_verify_block_authorization() {
            DagVerifyBlockAuthorizationPreparation::Snapshot(snapshot) => snapshot,
            DagVerifyBlockAuthorizationPreparation::Step(_) => {
                anyhow::bail!("verification cursor must await authorization")
            }
        };
        let vdf = runtime.apply_verify_block_authorization(
            &authorization_snapshot,
            DagDposAuthorizationFacts {
                vrf_key: Some([0x44; 32]),
                vrf_key_found: true,
                sender_eligible_vote_count: 1,
                vdf_sortition_max_vote_count: 1,
                eligibility_status: crate::dag::DAG_VERIFY_DPOS_STATUS_ELIGIBLE,
            },
        )?;
        let stale_snapshot = runtime.snapshot_verify_block_vdf(vdf.cursor_id)?;

        begin_verify_block_session_with_mapping(
            &mut runtime,
            7,
            5,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        )?;
        let error = runtime
            .complete_verify_block_vdf(&stale_snapshot, crate::dag::DAG_VERIFY_VDF_STATUS_VALID)
            .expect_err("a replacement cursor must reject the stale VDF completion");
        assert!(
            error
                .to_string()
                .contains("DAG_VERIFY_SESSION_VDF_CURSOR_MISMATCH")
        );
        let replacement = runtime.verify_block_session_next();
        assert_eq!(replacement.status, DAG_VERIFY_SESSION_STATUS_ACTIVE);
        assert_eq!(
            replacement.action,
            DAG_VERIFY_SESSION_ACTION_TRANSACTION_QUERY
        );
    }
    drop(service);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn verify_gas_skips_tip_lookup_when_count_policy_does_not_require_it() -> Result<()> {
    let path = temp_path("rustaxa_consensus_dag_service_verify_gas_no_tip_lookup");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let tip = H256::from([0x71u8; 32]);
    storage
        .dag()
        .write(tip, 4, 0, &signed_dag_block_rlp(4, 25))?;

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
        begin_verify_session_for_gas(&mut runtime, tip)?;
        storage.dag().remove(tip)?;
        let complete = runtime.verify_block_session_report_gas(DagVerifyBlockGasReport {
            block_gas_estimation: 10,
            estimated_transactions_weight: 10,
            dag_gas_limit: 20,
            pbft_gas_limit: 100,
        })?;
        assert!(complete.complete);
        assert_eq!(complete.reject_code, 0);
    }
    drop(service);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn verify_gas_loads_retained_tips_only_when_count_policy_requires_it() -> Result<()> {
    let path = temp_path("rustaxa_consensus_dag_service_verify_gas_required_tip_lookup");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let tip = H256::from([0x72u8; 32]);
    storage
        .dag()
        .write(tip, 4, 0, &signed_dag_block_rlp(4, 25))?;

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
        begin_verify_session_for_gas(&mut runtime, tip)?;
        let complete = runtime.verify_block_session_report_gas(DagVerifyBlockGasReport {
            block_gas_estimation: 10,
            estimated_transactions_weight: 10,
            dag_gas_limit: 20,
            pbft_gas_limit: 30,
        })?;
        assert!(complete.complete);
        assert_eq!(
            complete.reject_code,
            crate::dag::DAG_VERIFY_REJECT_BLOCK_TOO_BIG
        );

        begin_verify_session_for_gas(&mut runtime, tip)?;
        storage.dag().remove(tip)?;
        let missing = runtime.verify_block_session_report_gas(DagVerifyBlockGasReport {
            block_gas_estimation: 10,
            estimated_transactions_weight: 10,
            dag_gas_limit: 20,
            pbft_gas_limit: 30,
        })?;
        assert_eq!(
            missing.reject_code,
            crate::dag::DAG_VERIFY_REJECT_MISSING_TIP
        );
    }
    drop(service);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn verify_gas_wrong_stage_rejects_before_retained_tip_lookup() -> Result<()> {
    let path = temp_path("rustaxa_consensus_dag_service_verify_gas_wrong_stage");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let tip = H256::from([0x73u8; 32]);
    storage
        .dag()
        .write(tip, 4, 0, &signed_dag_block_rlp(4, 25))?;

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
        begin_verify_session_for_gas(&mut runtime, tip)?;
        begin_verify_block_session_with_mapping(
            &mut runtime,
            7,
            5,
            vec![tip],
            Vec::new(),
            Vec::new(),
        )?;
        storage.dag().remove(tip)?;
        let invalid = runtime.verify_block_session_report_gas(DagVerifyBlockGasReport {
            block_gas_estimation: 10,
            estimated_transactions_weight: 10,
            dag_gas_limit: 20,
            pbft_gas_limit: 30,
        })?;
        assert_eq!(invalid.status, DAG_VERIFY_SESSION_STATUS_INVALID_REPORT);
        assert_eq!(
            invalid.error_code,
            "DAG_VERIFY_SESSION_UNEXPECTED_GAS_REPORT"
        );
    }
    drop(service);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}
