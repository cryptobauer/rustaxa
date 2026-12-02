//! Checks guarded vote, proposal, and finalization admission.

use super::*;

#[test]
fn guarded_vote_refusal_precedes_vrf_and_final_chain_reads() {
    use crate::pbft::execution_guard::{PbftExecutionRefusal, tests::Owner};
    use crate::pbft_vote_generation::{PbftVoteGenerationPublicInput, prepare_pbft_vote_vrf};
    let (service, final_chain) = service_with_test_chain(1, NODE_SECRET);
    let owner = Owner::new(1, usize::MAX);
    let service = service.with_offline_execution_guard(owner.guard()).unwrap();
    let wallet = proposer_sortition_request(NODE_SECRET, 10, 1, 1);
    let request = prepare_pbft_vote_vrf(PbftVoteGenerationPublicInput {
        wallet_index: 0,
        block_hash: owner.request.snapshot().link().block_hash,
        vote_type: PbftVoteType::Soft,
        period: 10,
        round: 1,
        step: 2,
        voter: wallet.expected_voter,
        voter_public_key: wallet.voter_public_key,
        vrf_public_key: wallet.expected_vrf_public_key,
    })
    .unwrap();
    let before = service.manager_state().state.snapshot();
    let refusal = service
        .prepare_state_vote_signing_guarded(
            &final_chain,
            request.clone(),
            vec![],
            owner.request.snapshot().block_rlp(),
        )
        .unwrap();
    assert!(matches!(refusal, Err(PbftExecutionRefusal::Invalid { .. })));
    let error = service
        .prepare_state_vote_signing(&final_chain, request, vec![])
        .unwrap_err();
    assert_eq!(error.to_string(), "PBFT_EXECUTION_ADMISSION_REQUIRED");
    assert_eq!(service.manager_state().state.snapshot(), before);
    assert_eq!(owner.executions.load(Ordering::SeqCst), 1);
}

#[test]
fn active_guard_refuses_cached_valid_proposed_block_before_admission() {
    use crate::pbft::execution_guard::tests::Owner;
    let (path, storage) = temp_storage("pbft_execution_guard_cached_admission");
    let owner = Owner::new(0, usize::MAX);
    let service = PbftService::restore(storage.clone(), config(0))
        .unwrap()
        .with_offline_execution_guard(owner.guard())
        .unwrap();
    let final_chain = final_chain_with_pillar_voters(storage.clone(), &[]);
    let dag = dag_service(storage);
    let link = owner.request.snapshot().link();
    service
        .publish_proposed_block(
            10,
            link.block_hash,
            link.pivot_dag_block_hash,
            owner.request.snapshot().block_rlp().to_vec(),
        )
        .unwrap();
    service
        .mark_proposed_block_valid(10, link.block_hash)
        .unwrap();
    let before = service.manager_state().state.snapshot();
    let entry = service.proposed_block(10, link.block_hash).unwrap();
    assert!(entry.is_valid);
    let error = service
        .admit_proposed_block(
            &final_chain,
            &dag,
            PbftProposedBlockAdmissionRequest {
                period: 10,
                block_hash: link.block_hash,
                pbft_gas_limit: 1_000_000,
                extra_data_required: false,
                pillar_block_required: false,
            },
        )
        .unwrap_err();
    assert_eq!(error.to_string(), "PBFT_EXECUTION_ADMISSION_REQUIRED");
    assert_eq!(service.proposed_block(10, link.block_hash).unwrap(), entry);
    assert_eq!(service.manager_state().state.snapshot(), before);
    assert_eq!(owner.executions.load(Ordering::SeqCst), 0);
    drop(dag);
    drop(final_chain);
    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn cached_and_restored_candidate_cannot_commit_active_vote_marker() {
    use crate::consensus_state_actions::{ConsensusStateVoteCommit, ConsensusStateVoteTask};
    use crate::pbft::execution_guard::tests::Owner;
    let (path, storage) = temp_storage("pbft_execution_guard_marker");
    let owner = Owner::new(0, usize::MAX);
    let service = PbftService::restore(storage, config(0))
        .unwrap()
        .with_offline_execution_guard(owner.guard())
        .unwrap();
    let request = &owner.request;
    let link = request.snapshot().link();
    service
        .publish_proposed_block(
            10,
            link.block_hash,
            link.pivot_dag_block_hash,
            request.snapshot().block_rlp().to_vec(),
        )
        .unwrap();
    service
        .mark_proposed_block_valid(10, link.block_hash)
        .unwrap();
    let before = service.manager_state().state.snapshot();
    for (vote_type, step, commit) in [
        (
            PbftVoteType::Cert,
            3,
            ConsensusStateVoteCommit::SaveCertVotedBlock,
        ),
        (
            PbftVoteType::Next,
            4,
            ConsensusStateVoteCommit::MarkNextVotedValue,
        ),
    ] {
        let task = ConsensusStateVoteTask {
            period: 10,
            round: 1,
            step,
            vote_type,
            block_hash: link.block_hash,
            proposed_block_rlp: request.snapshot().block_rlp().to_vec(),
            commit,
        };
        assert_eq!(
            service
                .commit_state_vote_task(&task)
                .unwrap_err()
                .to_string(),
            "PBFT_EXECUTION_ADMISSION_REQUIRED"
        );
    }
    for (block_hash, commit, expected) in [
        (
            H256::zero(),
            ConsensusStateVoteCommit::SaveCertVotedBlock,
            "CONSENSUS_STATE_VALUE_COMMIT_REQUIRES_BLOCK",
        ),
        (
            H256::zero(),
            ConsensusStateVoteCommit::MarkNextVotedValue,
            "CONSENSUS_STATE_VALUE_COMMIT_REQUIRES_BLOCK",
        ),
        (
            link.block_hash,
            ConsensusStateVoteCommit::MarkNextVotedNull,
            "CONSENSUS_STATE_NULL_COMMIT_REQUIRES_NULL",
        ),
    ] {
        let task = ConsensusStateVoteTask {
            period: 10,
            round: 1,
            step: 4,
            vote_type: PbftVoteType::Next,
            block_hash,
            proposed_block_rlp: Vec::new(),
            commit,
        };
        assert_eq!(
            service
                .commit_state_vote_task(&task)
                .unwrap_err()
                .to_string(),
            expected
        );
    }
    assert_eq!(service.manager_state().state.snapshot(), before);
    assert_eq!(owner.executions.load(Ordering::SeqCst), 0);
    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn active_fresh_and_resume_refuse_before_primary_start() {
    use crate::pbft::execution_guard::tests::Owner;
    use crate::pbft::manager::PbftFinalizationExecutorStartMode;
    let (path, storage) = temp_storage("pbft_execution_guard_primary");
    let owner = Owner::new(0, usize::MAX);
    let service = PbftService::restore(storage.clone(), config(0))
        .unwrap()
        .with_offline_execution_guard(owner.guard())
        .unwrap();
    let dag = dag_service(storage);
    let before = service.manager_state().state.snapshot();
    let chain_before = service.pbft_chain_head();
    let fresh = reward_finalization_start_request(H256::repeat_byte(0x71));
    let mut resume = fresh.clone();
    resume.mode = PbftFinalizationExecutorStartMode::Resume {
        final_chain_last_block: 11,
    };
    for request in [fresh, resume] {
        assert_eq!(
            service
                .start_finalization_executor(&dag, request)
                .unwrap_err()
                .to_string(),
            "PBFT_CERTIFIED_EXECUTION_PREFLIGHT_UNAVAILABLE"
        );
    }
    assert_eq!(service.manager_state().state.snapshot(), before);
    assert_eq!(service.pbft_chain_head(), chain_before);
    drop(dag);
    drop(service);
    let _ = std::fs::remove_dir_all(path);
}
