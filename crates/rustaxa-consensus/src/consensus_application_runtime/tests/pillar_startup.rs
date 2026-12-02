use super::*;

#[test]
fn unavailable_persisted_pillar_vote_facts_require_retry() {
    let unavailable = PillarAnchorStateReport {
        effect_id: ConsensusEffectId {
            generation: 1,
            sequence: 2,
        },
        succeeded: false,
        block_header_rlp: Vec::new(),
        state_root: [0; 32],
        bridge_root: [0; 32],
        bridge_epoch: [0; 32],
        validator_vote_counts: Vec::new(),
        signer_vote_counts: Vec::new(),
        total_eligible_vote_count: 0,
        error_code: "DPOS_SNAPSHOT_UNAVAILABLE".into(),
    };
    assert_eq!(
        startup_persisted_pillar_vote_facts(&unavailable).unwrap(),
        StartupPersistedPillarVoteFacts::Retry
    );

    let mut ready = unavailable;
    ready.succeeded = true;
    ready.signer_vote_counts = vec![7];
    ready.total_eligible_vote_count = 11;
    assert_eq!(
        startup_persisted_pillar_vote_facts(&ready).unwrap(),
        StartupPersistedPillarVoteFacts::Ready {
            validator_vote_count: 7,
            total_eligible_vote_count: 11,
        }
    );

    ready.signer_vote_counts.push(8);
    assert!(startup_persisted_pillar_vote_facts(&ready).is_err());
}

#[test]
fn persisted_pillar_startup_propagates_stale_effect_reports() {
    for code in [
        "CONSENSUS_RUNTIME_STALE_EFFECT_REPORT",
        "CONSENSUS_RUNTIME_STALE_EFFECT_GENERATION",
    ] {
        let error = anyhow::anyhow!(code).context("PERSISTED_PILLAR_STARTUP");
        assert_eq!(
            startup_persisted_pillar_vote_report(Err(error))
                .unwrap_err()
                .root_cause()
                .to_string(),
            code
        );
    }

    assert_eq!(
        startup_persisted_pillar_vote_report(Err(anyhow::anyhow!(
            "PILLAR_ANCHOR_STATE_READ_FAILED"
        )))
        .unwrap(),
        StartupPersistedPillarVoteFacts::Retry
    );
}
