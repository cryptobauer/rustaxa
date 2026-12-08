use super::*;
use crate::dag::service::{DagVerifyBlockSession, DagVerifyBlockSessionAction};
use crate::dag::{
    DAG_VERIFY_DPOS_STATUS_ELIGIBLE, DAG_VERIFY_DPOS_STATUS_NOT_ELIGIBLE,
    DAG_VERIFY_REJECT_FAILED_VDF_VERIFICATION, DAG_VERIFY_REJECT_NOT_ELIGIBLE,
    construct_dag_vdf_message, construct_dag_vrf_input,
};
use crate::dag_transaction_service::tests::{PROPOSER_VRF_SECRET, service_config};
use rlp::RlpStream;
use rustaxa_storage::Config;
use rustaxa_vdf::prover::CancellationToken;
use rustaxa_vdf::sortition::{SortitionVerificationStage, prove_legacy_vdf_sortition};
use rustaxa_vdf::vrf::public_key_from_secret;
use std::cell::RefCell;

#[test]
fn proof_hit_advances_current_cursor_and_invalid_proofs_run_each_time() -> Result<()> {
    let path = tempfile::tempdir()?;
    let storage = Arc::new(Storage::new(Config::new(path.path().to_path_buf()))?);
    let config = service_config();
    let proposal_period_hash = H256::repeat_byte(0x91);
    let pivot = H256::repeat_byte(1);
    let vrf_public_key = public_key_from_secret(&PROPOSER_VRF_SECRET)?;
    let proof = prove_legacy_vdf_sortition(
        config.sortition.params.into(),
        &PROPOSER_VRF_SECRET,
        &construct_dag_vrf_input(1, proposal_period_hash),
        &construct_dag_vdf_message(pivot, &[]),
        1,
        1,
        &CancellationToken::new(),
    )?;
    let mut payload = RlpStream::new_list(4);
    payload.append(&proof.vrf_proof.as_slice());
    payload.append(&proof.vdf_proof);
    payload.append(&proof.vdf_output);
    payload.append(&proof.difficulty);
    let payload = payload.out().to_vec();
    let mut block = RlpStream::new_list(8);
    block.append(&pivot);
    block.append(&1_u64);
    block.append(&0_u64);
    block.append(&payload);
    block.begin_list(0);
    block.begin_list(0);
    block.append(&[0_u8; 65].as_slice());
    block.append(&0_u64);
    let bytes = block.out().to_vec();
    let root = DagTransactionService::restore(storage.clone(), config.clone())?;

    let crypto_checks = RefCell::new(Vec::new());
    let verify = |root: &DagTransactionService, cursor_id, period_hash, eligibility_status| {
        root.lock_dag()?.verify_block_session = Some(DagVerifyBlockSession {
            cursor_id,
            fingerprint: keccak256_bytes(&bytes),
            generation: 1,
            action: DagVerifyBlockSessionAction::VdfSortition {
                vote_count: 1,
                max_vote_count: 1,
                vrf_public_key,
            },
            tips: Vec::new(),
            proposal_period: 0,
            block_rlp: bytes.clone(),
            expected_transactions: 0,
            reject_code: 0,
            sender_eligible_vote_count: 1,
            vdf_sortition_max_vote_count: 1,
            eligibility_status,
            error_code: String::new(),
        });
        root.verify_block_vdf_observed(
            DagVerifyBlockVdfRequest {
                cursor_id,
                block_rlp: bytes.clone(),
                block_level: 1,
                proposal_period_hash: period_hash,
            },
            |_| {},
            Some(&mut |stage, _, _, passed| crypto_checks.borrow_mut().push((stage, passed))),
        )
    };

    benchmark_dag_proof::start();
    let first = verify(
        &root,
        1,
        proposal_period_hash,
        DAG_VERIFY_DPOS_STATUS_ELIGIBLE,
    )?;
    assert_eq!(first.action, 4);
    let denied = verify(
        &root,
        2,
        proposal_period_hash,
        DAG_VERIFY_DPOS_STATUS_NOT_ELIGIBLE,
    )?;
    assert_eq!(denied.cursor_id, 2);
    assert_eq!(denied.reject_code, DAG_VERIFY_REJECT_NOT_ELIGIBLE);
    for cursor in [3, 4] {
        let invalid = verify(&root, cursor, H256::zero(), DAG_VERIFY_DPOS_STATUS_ELIGIBLE)?;
        assert_eq!(
            invalid.reject_code,
            DAG_VERIFY_REJECT_FAILED_VDF_VERIFICATION
        );
    }
    let repeated = verify(
        &root,
        5,
        proposal_period_hash,
        DAG_VERIFY_DPOS_STATUS_ELIGIBLE,
    )?;
    assert_eq!(repeated.action, 4);
    let sample = benchmark_dag_proof::finish();
    assert_eq!(sample.cache_hits, 2);
    assert_eq!(sample.proof_calls, 3);
    assert_eq!(
        crypto_checks.take(),
        [
            (SortitionVerificationStage::Vrf, true),
            (SortitionVerificationStage::Vdf, true),
            (SortitionVerificationStage::Vrf, false),
            (SortitionVerificationStage::Vrf, false),
        ]
    );

    drop(root);
    let restored = DagTransactionService::restore(storage.clone(), config.clone())?;
    benchmark_dag_proof::start();
    let after_restore = verify(
        &restored,
        1,
        proposal_period_hash,
        DAG_VERIFY_DPOS_STATUS_ELIGIBLE,
    )?;
    assert_eq!(after_restore.action, 4);
    let sample = benchmark_dag_proof::finish();
    assert_eq!(sample.cache_hits, 0);
    assert_eq!(sample.proof_calls, 1);

    let mut change = SortitionParamsChange::genesis_default(config.sortition);
    change.threshold_upper += 1;
    storage
        .metadata()
        .write_sortition_params_change(0, &change.to_rlp_bytes())?;
    benchmark_dag_proof::start();
    verify(
        &restored,
        2,
        proposal_period_hash,
        DAG_VERIFY_DPOS_STATUS_ELIGIBLE,
    )?;
    let sample = benchmark_dag_proof::finish();
    assert_eq!(sample.cache_hits, 0);
    assert_eq!(sample.proof_calls, 1);

    storage
        .metadata()
        .write_sortition_params_change(0, &[0x80])?;
    let error = verify(
        &restored,
        3,
        proposal_period_hash,
        DAG_VERIFY_DPOS_STATUS_ELIGIBLE,
    )
    .expect_err("the current parameter row must decode before proof reuse");
    assert_eq!(error.to_string(), "DAG_VERIFY_SESSION_VDF_SORTITION_PARAMS");
    Ok(())
}
