//! Checks that a failed cleanup commit preserves both indexes for retry.

use super::*;
use crate::{
    PbftService,
    pbft_manager::{
        PbftManagerTransitionFact, PbftManagerTransitionKind, plan_pbft_manager_transition,
    },
    pbft_service::PbftServiceConfig,
    pbft_vote_runtime::PbftVoteAdmissionRuntime,
    verified_votes::{PbftVoteType, VerifiedVote},
};
use ethereum_types::{H160, H256};
use rustaxa_storage::{Column, Config};
use rustaxa_types::codec::rlp::pbft::SignedPbftBlockRlp;
use rustaxa_types::pbft::PbftBlockLink;
use std::convert::TryFrom;
use std::path::PathBuf;
use std::sync::Arc;

fn test_storage(name: &str) -> (Arc<Storage>, PathBuf) {
    let path = crate::test_paths::new_path(name);
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    (storage, path)
}

fn test_service(
    storage: Option<Arc<Storage>>,
    runtime: PbftVoteAdmissionRuntime,
) -> (PbftService, Option<PathBuf>) {
    let (storage, path) = match storage {
        Some(storage) => (storage, None),
        None => {
            let (storage, path) = test_storage("pbft_period_cleanup_service");
            (storage, Some(path))
        }
    };
    let service = PbftService::restore(
        storage,
        PbftServiceConfig {
            genesis_lambda_ms: 100,
            cacti_lambda_max_ms: 100,
            cacti_lambda_default_ms: 100,
            cacti_block: u64::MAX,
            max_exponential_lambda_ms: 60_000,
            max_steps: 13,
            deadline_ms: 400,
            block_propagation_ms: None,
            polling_interval_ms: 100,
            report_malicious_behaviour: true,
            magnolia_activation_period: 0,
            ficus_activation_period: 0,
            pillar_blocks_interval: 10,
            sync_level_size: 10,
            deep_syncing_threshold: 5,
            is_light_node: false,
            light_node_history: 0,
            network_identity: crate::network_api::NetworkNodeIdentity::default(),
            committee_size: 1,
            number_of_proposers: 1,
            dag_blocks_size: 50,
            ghost_path_move_back: 0,
            node_version: (0, 0, 0, 0),
            node_version_suffix: b"T".to_vec(),
            default_pbft_gas_limit: 1_000_000,
            cornus_activation_period: u64::MAX,
            cornus_pbft_gas_limit: 1_000_000,
            process_synced_policy: crate::pbft::service::PbftProcessSyncedPolicy {
                chain_id: 2999,
                lambda_min_ms: 100,
                lambda_change_interval: 10,
                lambda_change_ms: 10,
                consensus_delay_ms: 400,
                dpos_blocks_per_year: 500,
                recently_finalized_factor: 3,
            },
        },
    )
    .unwrap();
    *service.verified_votes().lock().unwrap() = runtime;
    (service, path)
}

fn vote(hash: u64, period: u64) -> VerifiedVote {
    VerifiedVote::new(
        H256::from_low_u64_be(hash),
        H256::from_low_u64_be(hash + 100),
        H160::from_low_u64_be(hash),
        period,
        1,
        3,
        PbftVoteType::Cert,
        1,
    )
    .unwrap()
}

fn proposed_block(period: u64, timestamp: u64) -> (Vec<u8>, PbftBlockLink) {
    let mut stream = rlp::RlpStream::new_list(8);
    stream.append(&H256::from_low_u64_be(period));
    stream.append(&H256::from_low_u64_be(period + 1));
    stream.append(&H256::from_low_u64_be(period + 2));
    stream.append(&H256::from_low_u64_be(period + 3));
    stream.append(&period);
    stream.append(&timestamp);
    stream.append(&H256::from_low_u64_be(period + 4));
    stream.append(&vec![0_u8; 65]);
    let block_rlp = stream.out().to_vec();
    let link = PbftBlockLink::try_from(SignedPbftBlockRlp::new(&block_rlp))
        .expect("test PBFT block should decode");
    (block_rlp, link)
}

fn record_committed_reset(service: &PbftService, target_period: u64) {
    let plan = plan_pbft_manager_transition(PbftManagerTransitionFact {
        kind: PbftManagerTransitionKind::ResetConsensus,
        period: 1,
        round: 1,
        step: 1,
        target_round: 1,
        current_round_lambda_ms: 100,
        target_round_lambda_ms: 100,
        default_lambda_ms: 100,
        max_exponential_lambda_ms: 60_000,
        max_steps: 13,
        network_next_voting_step: 0,
        deadline_ms: 400,
        polling_interval_ms: 100,
        next_step_time_ms: 400,
        cacti_hardfork: false,
        has_cert_voted_block: false,
        executed_pbft_block: false,
    });
    assert!(plan.error_code.is_empty());
    service
        .manager_state()
        .state
        .record_committed_reset(target_period, &plan);
}

#[test]
fn period_advance_commit_failure_preserves_state_and_retries() {
    let (storage, path) = test_storage("rustaxa_consensus_period_cleanup_retry");
    let mut runtime = PbftVoteAdmissionRuntime::new();
    runtime
        .verified_votes_mut()
        .add_verified_vote(vote(1, 11), None)
        .unwrap();
    runtime
        .verified_votes_mut()
        .add_verified_vote(vote(2, 12), None)
        .unwrap();
    let service = test_service(Some(storage.clone()), runtime).0;
    let (old_rlp, old_link) = proposed_block(11, 900);
    let (kept_rlp, kept_link) = proposed_block(13, 901);
    let old_hash = old_link.block_hash;
    let kept_hash = kept_link.block_hash;
    {
        let mut proposed = service.proposed_blocks().write().unwrap();
        proposed.push(11, old_hash, old_link.pivot_dag_block_hash, old_rlp.clone());
        proposed.push(
            13,
            kept_hash,
            kept_link.pivot_dag_block_hash,
            kept_rlp.clone(),
        );
    }

    let mut batch = storage.create_write_batch();
    storage
        .batch_put_raw(
            &mut batch,
            Column::ProposedPbftBlocks,
            old_hash.as_bytes(),
            &old_rlp,
        )
        .unwrap();
    storage
        .batch_put_raw(
            &mut batch,
            Column::ProposedPbftBlocks,
            kept_hash.as_bytes(),
            &kept_rlp,
        )
        .unwrap();
    storage.commit_write_batch_with_sync(batch, false).unwrap();

    let missing_reset = service
        .apply_period_advance(13)
        .expect("missing provenance returns a rejected snapshot");
    assert_eq!(
        missing_reset.error_code,
        "PBFT_MANAGER_ADVANCE_PERIOD_RESET_NOT_COMMITTED"
    );
    assert_eq!(
        service
            .verified_votes()
            .lock()
            .unwrap()
            .verified_votes()
            .size(),
        2
    );
    assert!(
        service
            .proposed_blocks()
            .read()
            .unwrap()
            .contains(11, old_hash)
    );

    record_committed_reset(&service, 13);
    let commit_error = service
        .apply_period_advance_with_commit(13, |_, _| {
            Err(anyhow::anyhow!("injected commit failure"))
        })
        .expect_err("durable cleanup failure must stop publication");
    assert!(commit_error.to_string().contains(CLEANUP_STORAGE_COMMIT));
    assert_eq!(service.manager_state().state.snapshot().period, 1);
    assert!(
        service
            .manager_state()
            .state
            .plan_advance_period_after_reset(12)
            .accepted,
        "failed cleanup must preserve committed-reset provenance"
    );
    assert_eq!(
        service
            .verified_votes()
            .lock()
            .unwrap()
            .verified_votes()
            .size(),
        2
    );
    assert!(
        service
            .proposed_blocks()
            .read()
            .unwrap()
            .contains(11, old_hash)
    );
    assert!(
        storage
            .get_raw(Column::ProposedPbftBlocks, old_hash.as_bytes())
            .unwrap()
            .is_some()
    );

    let applied = service
        .apply_period_advance(13)
        .expect("combined period commit should recover on retry");
    assert_eq!(applied.period, 13);
    assert!(applied.error_code.is_empty());
    assert_eq!(
        service
            .verified_votes()
            .lock()
            .unwrap()
            .verified_votes()
            .size(),
        1
    );
    assert!(
        !service
            .proposed_blocks()
            .read()
            .unwrap()
            .contains(11, old_hash)
    );
    assert!(
        service
            .proposed_blocks()
            .read()
            .unwrap()
            .contains(13, kept_hash)
    );
    assert!(
        storage
            .get_raw(Column::ProposedPbftBlocks, old_hash.as_bytes())
            .unwrap()
            .is_none()
    );
    assert!(
        storage
            .get_raw(Column::ProposedPbftBlocks, kept_hash.as_bytes())
            .unwrap()
            .is_some()
    );

    let duplicate = service
        .apply_period_advance(13)
        .expect("duplicate report returns a rejected snapshot");
    assert_eq!(duplicate.period, 13);
    assert_eq!(
        duplicate.error_code,
        "PBFT_MANAGER_ADVANCE_PERIOD_NON_INCREASING_PERIOD"
    );

    drop(service);
    let restarted = test_service(Some(storage.clone()), PbftVoteAdmissionRuntime::new()).0;
    assert!(
        !restarted
            .proposed_blocks()
            .read()
            .unwrap()
            .contains(11, old_hash)
    );
    assert!(
        restarted
            .proposed_blocks()
            .read()
            .unwrap()
            .contains(13, kept_hash)
    );
    drop(restarted);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn cleanup_noop_and_invalid_relation_are_typed() {
    let (service, path) = test_service(None, PbftVoteAdmissionRuntime::new());
    let no_op = service.cleanup_period_state(12, 13).unwrap();
    assert_eq!(no_op.status, PbftPeriodStateCleanupStatus::NotRequired);
    assert!(no_op.transition_published);
    assert!(!no_op.persistence_required);
    record_committed_reset(&service, 13);
    let snapshot = service.apply_period_advance(13).unwrap();
    assert_eq!(snapshot.period, 13);
    assert!(snapshot.error_code.is_empty());

    service
        .verified_votes()
        .lock()
        .unwrap()
        .verified_votes_mut()
        .add_verified_vote(vote(3, 11), None)
        .unwrap();
    let vote_only = service.cleanup_period_state(12, 13).unwrap();
    assert_eq!(vote_only.status, PbftPeriodStateCleanupStatus::Applied);
    assert_eq!(vote_only.verified_votes_removed, 1);
    assert_eq!(vote_only.proposed_blocks_removed, 0);
    assert!(!vote_only.persistence_required);
    assert_eq!(vote_only.persistence_applied_deletes, 0);

    let empty_chain = service.cleanup_period_state(0, 1).unwrap();
    assert_eq!(empty_chain.status, PbftPeriodStateCleanupStatus::Rejected);
    assert_eq!(empty_chain.error_code, CLEANUP_EMPTY_FINALIZED_CHAIN);

    let invalid = service.cleanup_period_state(12, 14).unwrap();
    assert_eq!(invalid.status, PbftPeriodStateCleanupStatus::Rejected);
    assert!(!invalid.transition_published);
    assert_eq!(invalid.error_code, CLEANUP_INVALID_SUCCESSOR);

    let overflow = service.cleanup_period_state(u64::MAX, u64::MAX).unwrap();
    assert_eq!(overflow.status, PbftPeriodStateCleanupStatus::Rejected);
    assert_eq!(overflow.error_code, CLEANUP_INVALID_SUCCESSOR);

    drop(service);
    if let Some(path) = path {
        let _ = std::fs::remove_dir_all(path);
    }
}
