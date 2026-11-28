//! Checks weighted certificate validation and exact slashing reports.

use super::*;

#[test]
fn sync_cert_bundle_rejects_shape_before_verified_vote_mutation() {
    let (path, storage) = temp_storage("pbft_sync_cert_shape_preflight");
    let service = PbftService::restore(storage.clone(), config(0)).unwrap();
    let final_chain = final_chain_with_vote_validator(
        storage,
        voter_from_secret(&NODE_SECRET),
        vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
        5_000,
    );
    let block_hash = H256::repeat_byte(0x81);
    let wrong_period_vote = generated_vote_at_period(block_hash, 2);

    let result = service
        .begin_pbft_sync_cert_bundle(
            &final_chain,
            1,
            block_hash,
            vec![wrong_period_vote.vote_rlp],
            || anyhow::bail!("shape rejection must not resolve account facts"),
        )
        .unwrap();

    assert_eq!(result.action, PbftSyncCertBundleAction::Rejected);
    assert_eq!(result.status, PbftSyncCertVoteBundleStatus::PeriodMismatch);
    assert!(result.weighted_vote_rlps.is_empty());
    assert!(result.slashing_transaction_effect.is_none());
    assert_eq!(service.verified_votes_size().unwrap(), 0);

    drop(final_chain);
    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn sync_cert_bundle_accepts_ordinary_vote_without_resolving_account_facts() {
    let (path, storage) = temp_storage("pbft_sync_cert_ordinary_lazy_slashing");
    let service = PbftService::restore(storage.clone(), config(0)).unwrap();
    let final_chain = final_chain_with_vote_validator(
        storage,
        voter_from_secret(&NODE_SECRET),
        vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
        5_000,
    );
    let block_hash = H256::repeat_byte(0x85);
    let vote = generated_vote_at_period(block_hash, 1);

    let result = service
        .begin_pbft_sync_cert_bundle(&final_chain, 1, block_hash, vec![vote.vote_rlp], || {
            anyhow::bail!("ordinary certificate must not resolve account facts")
        })
        .unwrap();

    assert_eq!(result.action, PbftSyncCertBundleAction::Accepted);
    assert!(result.slashing_transaction_effect.is_none());

    drop(final_chain);
    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn sync_cert_bundle_pauses_reports_exact_effect_and_then_accepts() {
    let (path, storage) = temp_storage("pbft_sync_cert_resumable_slashing");
    let voter = voter_from_secret(&NODE_SECRET);
    let submitter = [0x78; 20];
    let service_config = config(0);
    let service = PbftService::restore(storage.clone(), service_config).unwrap();
    let final_chain = final_chain_with_vote_validator_and_account(
        storage,
        voter,
        vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
        5_000,
        submitter,
    );
    let submitter_facts = vec![SlashingSubmitterIdentity {
        wallet_index: 0,
        address: submitter,
        nonce: U256::zero(),
        balance: U256::from(1_000_000u64),
    }];
    let conflicting = generated_vote_at_period(H256::repeat_byte(0x82), 1);
    let initial = service
        .admit_and_persist_verified_vote_with_final_chain(
            &final_chain,
            &conflicting.vote_rlp,
            vote_validation_request(false, 0),
            PbftVoteEventFactFlags {
                vote_already_known: false,
                carries_proposed_block: true,
                valid_stale_reward_vote: false,
            },
            PbftVoteProgressContext {
                current_period: 1,
                current_round: 1,
                max_future_period_delta: u64::MAX,
                two_t_plus_one_threshold: Some(1),
                require_proposed_block_sidecar: false,
                slashing_enabled: true,
            },
            &[],
        )
        .unwrap();
    assert!(initial.validation.accepted);

    let block_hash = H256::repeat_byte(0x83);
    let incoming = generated_vote_at_period(block_hash, 1);
    let resolver_calls = std::cell::Cell::new(0_u64);
    let mut resolve_submitters = || {
        resolver_calls.set(resolver_calls.get() + 1);
        Ok(submitter_facts.clone())
    };
    let awaiting = service
        .begin_pbft_sync_cert_bundle(
            &final_chain,
            1,
            block_hash,
            vec![incoming.vote_rlp],
            &mut resolve_submitters,
        )
        .unwrap();
    assert_eq!(awaiting.action, PbftSyncCertBundleAction::AwaitingSlashing);
    assert_eq!(resolver_calls.get(), 1);
    assert!(awaiting.weighted_vote_rlps.is_empty());
    let effect = awaiting
        .slashing_transaction_effect
        .as_ref()
        .expect("conflict pauses for one external effect");

    assert!(
        service
            .report_pbft_sync_cert_bundle_slashing(
                awaiting.session_id,
                awaiting.effect_id + 1,
                effect.proof_hash,
                false,
                &mut resolve_submitters,
            )
            .is_err()
    );
    let accepted = service
        .report_pbft_sync_cert_bundle_slashing(
            awaiting.session_id,
            awaiting.effect_id,
            effect.proof_hash,
            false,
            &mut resolve_submitters,
        )
        .unwrap();
    assert_eq!(resolver_calls.get(), 1);
    assert_eq!(accepted.action, PbftSyncCertBundleAction::Accepted);
    assert_eq!(accepted.weighted_vote_rlps.len(), 1);
    assert!(accepted.slashing_transaction_effect.is_none());

    let duplicate = service
        .report_pbft_sync_cert_bundle_slashing(
            awaiting.session_id,
            awaiting.effect_id,
            effect.proof_hash,
            false,
            &mut resolve_submitters,
        )
        .unwrap();
    assert_eq!(duplicate, accepted);
    assert_eq!(resolver_calls.get(), 1);

    let retry_hash = H256::repeat_byte(0x84);
    let retry_vote = generated_vote_at_period(retry_hash, 1);
    let pending = service
        .begin_pbft_sync_cert_bundle(
            &final_chain,
            1,
            retry_hash,
            vec![retry_vote.vote_rlp.clone()],
            || Ok(submitter_facts.clone()),
        )
        .unwrap();
    assert_eq!(pending.action, PbftSyncCertBundleAction::AwaitingSlashing);
    assert!(
        !service
            .abort_pbft_sync_cert_bundle(pending.session_id + 1)
            .unwrap()
    );
    assert!(
        service
            .abort_pbft_sync_cert_bundle(pending.session_id)
            .unwrap()
    );
    let restarted = service
        .begin_pbft_sync_cert_bundle(
            &final_chain,
            1,
            retry_hash,
            vec![retry_vote.vote_rlp],
            || Ok(submitter_facts.clone()),
        )
        .unwrap();
    assert_eq!(restarted.action, PbftSyncCertBundleAction::AwaitingSlashing);
    assert_ne!(restarted.session_id, pending.session_id);
    assert!(
        service
            .abort_pbft_sync_cert_bundle(restarted.session_id)
            .unwrap()
    );

    drop(final_chain);
    drop(service);
    let _ = std::fs::remove_dir_all(path);
}
