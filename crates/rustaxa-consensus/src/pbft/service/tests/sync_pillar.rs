//! Checks the pillar vote bundle and sync admission generation.

use super::*;

#[test]
fn sync_admission_native_pillar_bundle_accepts_valid_votes() -> Result<()> {
    let (path, storage) = temp_storage("rustaxa_consensus_sync_pillar_valid");
    let secret = [0xb1; 32];
    let voter = voter_from_secret(&secret);
    let final_chain = final_chain_with_pillar_voters(storage.clone(), &[voter]);
    let service = PbftService::restore(storage.clone(), config(1))?;
    service.complete_bootstrap();
    service.complete_pillar_bootstrap()?;
    let (anchor, anchor_rlp) = pillar_current_data(0);
    service.apply_pillar_current_block_data_for_generation(anchor_rlp, 0)?;
    let (vote, _) = signed_pillar_vote(secret, 1, anchor.hash());
    let pending = advance_sync_admission_to_pillar(&service, 1);
    assert_eq!(
        pending.next_check,
        crate::pbft::sync::PbftSyncProcessRuntimeNextCheck::ValidatePillarVotes
    );

    let accepted = service
        .validate_pbft_sync_admission_pillar_votes(
            &final_chain,
            vec![PillarVoteRlpPayload {
                vote_rlp: vote.encode_rlp(),
            }],
        )
        .expect("exact pillar report");
    assert_eq!(
        accepted.status,
        crate::pbft::sync::PbftSyncAdmissionSessionStatus::Accepted
    );
    assert!(accepted.plan.accept_period_data);

    drop(service);
    drop(final_chain);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn sync_admission_native_pillar_bundle_maps_empty_and_unavailable_to_invalid() -> Result<()> {
    for (name, complete_pillar) in [("empty", true), ("unavailable", false)] {
        let (path, storage) = temp_storage(&format!("rustaxa_consensus_sync_pillar_{name}"));
        let final_chain = final_chain_with_pillar_voters(storage.clone(), &[]);
        let service = PbftService::restore(storage.clone(), config(1))?;
        service.complete_bootstrap();
        if complete_pillar {
            service.complete_pillar_bootstrap()?;
        }
        advance_sync_admission_to_pillar(&service, 1);

        let rejected = service
            .validate_pbft_sync_admission_pillar_votes(
                &final_chain,
                if complete_pillar {
                    Vec::new()
                } else {
                    vec![PillarVoteRlpPayload {
                        vote_rlp: vec![0xc0],
                    }]
                },
            )
            .expect("invalid pillar report");
        assert_eq!(
            rejected.status,
            crate::pbft::sync::PbftSyncAdmissionSessionStatus::FailedPeer
        );
        assert!(!rejected.plan.clear_sync_queue);
        assert!(rejected.plan.report_malicious_peer);

        drop(service);
        drop(final_chain);
        drop(storage);
        std::fs::remove_dir_all(path)?;
    }
    Ok(())
}

#[test]
fn sync_admission_native_pillar_stale_generation_preserves_replacement() -> Result<()> {
    let (path, storage) = temp_storage("rustaxa_consensus_sync_pillar_stale");
    let service = PbftService::restore(storage.clone(), config(1))?;
    service.complete_bootstrap();
    advance_sync_admission_to_pillar(&service, 1);
    let stale_identity = service
        .manager
        .pbft_sync_admission_pillar_request()
        .expect("pillar request identity");

    assert!(service.begin_pbft_sync_admission(sync_pillar_admission_fact(2)));
    assert!(
        service
            .manager
            .report_pbft_sync_admission_pillar_status_exact(
                stale_identity,
                crate::pbft::sync::PbftSyncFactStatus::Valid,
            )
            .is_none()
    );
    let replacement = service
        .pbft_sync_admission_next()
        .expect("replacement remains active");
    assert_eq!(replacement.cursor, 0);
    assert_eq!(
        replacement.next_check,
        crate::pbft::sync::PbftSyncProcessRuntimeNextCheck::ValidateFinalChainHash
    );

    drop(service);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}
