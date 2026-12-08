use super::*;
use crate::test_events::capture;
use tracing::Level;

#[test]
fn delayed_metrics_recover_when_their_own_values_are_published() {
    let registry = Metrics::default();
    let old_sample = rustaxa_consensus::ConsensusLiveStatus {
        period: 10,
        round: 1,
        step: 1,
        finalized_chain_size: 9,
        syncing_period: 9,
        sync_queue_size: 0,
    };
    fn publish_consensus(
        state: &mut crate::metrics::validator::Validator,
        value: rustaxa_consensus::ConsensusLiveStatus,
    ) {
        state.consensus = Some(value);
    }
    let old_block = FinalizedBlock {
        number: 9,
        transactions_count: 0,
        timestamp: 5,
    };
    registry.record_sample(Collector::Consensus, 1.0, |state| {
        publish_consensus(state, old_sample);
    });
    registry.record_finalized_block(old_block);
    let pending = Mutex::new(Some((10, [10; 32])));
    let now = Instant::now();
    let mut sample_delay = UpdateDelay::default();
    let mut finalization_delay = UpdateDelay::default();

    let logs = capture(|| {
        for seconds in [0, 1, 5, 6] {
            let now = now + Duration::from_secs(seconds);
            registry.record_sample_error(Collector::Consensus);
            sample_delay.observe("consensus", Update::Failed, now);
            let update = update_finalization(&registry, &pending, |number, hash| {
                assert_eq!((number, hash), (10, [10; 32]));
                anyhow::bail!("Block read unavailable");
            });
            assert!(update == Update::Failed);
            finalization_delay.observe("finalization", update, now);
            let metrics = registry.scrape();
            assert!(metrics.contains("\npbft_period 10\n"));
            assert!(metrics.contains("\npbft_block_number 9\n"));
            assert!(metrics.contains("collector=\"consensus\"} 1\n"));
        }

        let update = update_finalization(&registry, &pending, |_, _| Ok(None));
        assert!(update == Update::Unchanged);
        finalization_delay.observe("finalization", update, now + Duration::from_secs(7));
        assert_eq!(*pending.lock().unwrap(), None);
        let metrics = registry.scrape();
        assert!(metrics.contains("rustaxa_collector_errors_total{collector=\"consensus\"} 4\n"));
        assert!(
            metrics.contains("rustaxa_collector_errors_total{collector=\"finalized_detail\"} 5\n")
        );

        registry.record_sample(Collector::Consensus, 2.0, |state| {
            publish_consensus(
                state,
                rustaxa_consensus::ConsensusLiveStatus {
                    period: 11,
                    ..old_sample
                },
            );
        });
        sample_delay.observe("consensus", Update::Published, now + Duration::from_secs(8));
        let metrics = registry.scrape();
        assert!(metrics.contains("\npbft_period 11\n"));
        assert!(metrics.contains("\npbft_block_number 9\n"));

        *pending.lock().unwrap() = Some((11, [11; 32]));
        let update = update_finalization(&registry, &pending, |number, _| {
            Ok(Some(FinalizedBlock {
                number,
                ..old_block
            }))
        });
        finalization_delay.observe("finalization", update, now + Duration::from_secs(9));
        assert_eq!(*pending.lock().unwrap(), None);
        assert!(registry.scrape().contains("\npbft_block_number 11\n"));
    });

    assert_eq!(logs.len(), 4);
    for (log, (level, event, operation, elapsed_ms)) in logs.iter().zip([
        (Level::WARN, "metrics_update_delayed", "consensus", 5_000),
        (Level::WARN, "metrics_update_delayed", "finalization", 5_000),
        (Level::INFO, "metrics_update_resumed", "consensus", 8_000),
        (Level::INFO, "metrics_update_resumed", "finalization", 9_000),
    ]) {
        assert_eq!(log.target, "rustaxa::metrics");
        assert_eq!(log.level, level);
        assert_eq!(log.fields["event"], event);
        assert_eq!(log.fields["operation"], operation);
        assert_eq!(log.fields["elapsed_ms"], elapsed_ms);
    }
}

#[test]
fn collector_success_is_independent_and_unknown_replaces_known_zero() {
    use crate::metrics::validator::{Network, Validator};
    use rustaxa_consensus::ConsensusVoteStatus;

    let registry = Metrics::default();
    let mut sampler = sampling::Sampler::default();
    let initial = registry.scrape();
    assert!(!initial.contains("rustaxa_validator_vote_weight_known"));
    assert!(!initial.contains("rustaxa_collector_last_success_timestamp_seconds"));
    let record_votes = |state: &mut Validator, votes| state.votes = Some(votes);
    sampler.collect(
        &registry,
        Collector::VoteWeight,
        Ok(ConsensusVoteStatus {
            current_node_votes: Some(0),
            total_eligible_votes: Some(25),
        }),
        record_votes,
    );
    let previous = registry.scrape();
    let vote_timestamp = previous
        .lines()
        .find(|line| {
            line.starts_with(
                "rustaxa_collector_last_success_timestamp_seconds{collector=\"vote_weight\"}",
            )
        })
        .unwrap();
    assert!(previous.contains("\nrustaxa_validator_vote_weight_known 1\n"));
    sampler.collect(
        &registry,
        Collector::VoteWeight,
        Err(anyhow::anyhow!("unavailable")),
        record_votes,
    );
    sampler.collect(
        &registry,
        Collector::Network,
        Ok(Network {
            peers: 1,
            discovered: 2,
            syncing_seconds: 0,
        }),
        |state, network| state.network = Some(network),
    );
    let stale = registry.scrape();
    assert!(stale.contains(vote_timestamp));
    assert!(stale.contains("\nnetwork_peers_count 1\n"));
    assert!(
        stale.contains("rustaxa_collector_last_success_timestamp_seconds{collector=\"network\"}")
    );
    sampler.collect(
        &registry,
        Collector::VoteWeight,
        Ok(ConsensusVoteStatus {
            current_node_votes: None,
            total_eligible_votes: None,
        }),
        record_votes,
    );
    let unknown = registry.scrape();
    assert!(unknown.contains("\nrustaxa_validator_vote_weight_known 0\n"));
    assert!(unknown.contains("\npbft_votes_count 0\n"));
    assert!(!unknown.contains("rustaxa_network_eligible_vote_weight"));
}

#[test]
fn durable_head_restarts_and_advances_independently_of_block_details() {
    let metrics = Metrics::default();
    metrics.initialize_finalized_period(8);
    let restored = metrics.scrape();
    assert!(restored.contains("\nrustaxa_finalized_period 8\n"));
    assert!(!restored.contains("rustaxa_finalization_last_advance_timestamp_seconds"));
    let pending = Mutex::new(None);
    assert!(!queue_finalization(&metrics, &pending, 8, [8; 32]));
    assert!(!queue_finalization(&metrics, &pending, 7, [7; 32]));
    assert_eq!(metrics.scrape(), restored);
    assert!(queue_finalization(&metrics, &pending, 9, [9; 32]));
    assert!(queue_finalization(&metrics, &pending, 10, [10; 32]));
    assert!(
        update_finalization(&metrics, &pending, |number, hash| {
            assert_eq!((number, hash), (10, [10; 32]));
            Ok(Some(FinalizedBlock {
                number,
                transactions_count: 0,
                timestamp: 12,
            }))
        }) == Update::Published
    );
    let advanced = metrics.scrape();
    assert!(advanced.contains("\nrustaxa_finalized_period 10\n"));
    assert!(advanced.contains("\nrustaxa_finalization_advances_total 2\n"));
    assert!(advanced.contains("\npbft_block_number 10\n"));
    assert!(advanced.contains("\nrustaxa_finalization_last_advance_timestamp_seconds "));
    assert!(!queue_finalization(&metrics, &pending, 10, [11; 32]));
    assert!(!queue_finalization(&metrics, &pending, 9, [9; 32]));
    assert_eq!(*pending.lock().unwrap(), None);
    assert_eq!(metrics.scrape(), advanced);
}

#[test]
fn stopped_scheduler_keeps_queue_sample_and_clears_the_target() {
    use rustaxa_execution::production_owner::socket_host::NetworkMetricsStatus;

    let metrics = Metrics::default();
    let mut sampler = sampling::Sampler::default();
    let live = NetworkMetricsStatus {
        sync_status_available: true,
        sync_active: true,
        sync_target_period: Some(40),
        packet_queue_available: true,
        packet_queue_depth: 6,
        packet_queue_limit: 5,
    };
    sampler.sample_network_status(&metrics, live);
    let good = metrics.scrape();
    let last_success = good
        .lines()
        .find(|line| {
            line.starts_with(
                "rustaxa_collector_last_success_timestamp_seconds{collector=\"packet_queue\"}",
            )
        })
        .unwrap();
    sampler.sample_network_status(
        &metrics,
        NetworkMetricsStatus {
            sync_status_available: false,
            sync_active: false,
            sync_target_period: None,
            packet_queue_available: false,
            packet_queue_depth: 0,
            ..live
        },
    );
    let stale = metrics.scrape();
    assert!(stale.contains(last_success));
    assert!(stale.contains("rustaxa_collector_errors_total{collector=\"packet_queue\"} 1"));
    assert!(stale.contains("\nrustaxa_packet_queue_depth 6\n"));
    assert!(stale.contains("\nrustaxa_sync_active 1\n"));
    assert!(!stale.contains("rustaxa_sync_target_period"));
}

#[test]
fn round_snapshot_omits_unknown_thresholds_and_clears_after_read_error() {
    use rustaxa_consensus::{ValidatorNextRoundStatus, ValidatorRoundStatus, VoteQuorumStatus};

    let metrics = Metrics::default();
    let mut sampler = sampling::Sampler::default();
    let round = ValidatorRoundStatus {
        period: 21,
        round: 4,
        step: 5,
        phase: "finish_polling",
        soft_marker: Some("null"),
        cert_marker: Some("candidate"),
        soft: VoteQuorumStatus {
            weight: 0,
            threshold: None,
        },
        cert: VoteQuorumStatus {
            weight: 8,
            threshold: Some(8),
        },
        next_value: Some(VoteQuorumStatus {
            weight: 7,
            threshold: Some(8),
        }),
        next_null: Some(VoteQuorumStatus {
            weight: 0,
            threshold: Some(8),
        }),
        next_step_threshold: Some(5),
        network_next_step: Some(6),
        next_round: Some(ValidatorNextRoundStatus {
            target_round: 5,
            source_round: 4,
            source_step: 4,
            source: "next_null",
        }),
    };
    let publish = |state: &mut crate::metrics::validator::Validator, status| {
        state.pbft_round = Some(status);
    };
    sampler.collect(&metrics, Collector::PbftQuorum, Ok(round), publish);
    let observed = metrics.scrape();
    assert!(observed.contains("rustaxa_pbft_snapshot_period 21\n"));
    assert!(observed.contains("rustaxa_pbft_snapshot_round 4\n"));
    assert!(observed.contains("rustaxa_pbft_snapshot_step 5\n"));
    assert!(observed.contains("rustaxa_pbft_snapshot_phase{phase=\"finish_polling\"} 1\n"));
    assert!(observed.contains("rustaxa_pbft_quorum_max_verified_weight{kind=\"soft\"} 0\n"));
    assert!(!observed.contains("rustaxa_pbft_quorum_threshold{kind=\"soft\"}"));
    assert!(observed.contains("rustaxa_pbft_quorum_threshold{kind=\"cert\"} 8\n"));
    assert!(observed.contains("rustaxa_pbft_quorum_marker{kind=\"soft\",value=\"null\"} 1\n"));
    assert!(observed.contains("rustaxa_pbft_next_step_threshold 5\n"));
    assert!(observed.contains("rustaxa_pbft_network_next_step 6\n"));
    assert!(observed.contains("rustaxa_pbft_next_round_target 5\n"));
    assert!(observed.contains("rustaxa_pbft_next_round_source_step 4\n"));
    assert!(observed.contains("rustaxa_pbft_next_round_source{kind=\"next_null\"} 1\n"));

    sampler.collect(
        &metrics,
        Collector::PbftQuorum,
        Err(anyhow::anyhow!("unavailable")),
        publish,
    );
    let failed = metrics.scrape();
    assert!(!failed.contains("rustaxa_pbft_snapshot_period"));
    assert!(!failed.contains("rustaxa_pbft_quorum_max_verified_weight"));
    assert!(failed.contains("rustaxa_collector_errors_total{collector=\"pbft_quorum\"} 1\n"));
    assert!(
        failed.contains(
            "rustaxa_collector_last_success_timestamp_seconds{collector=\"pbft_quorum\"}"
        )
    );

    sampler.collect(
        &metrics,
        Collector::PbftQuorum,
        Ok(ValidatorRoundStatus {
            round: 5,
            step: 1,
            phase: "value_proposal",
            soft_marker: None,
            cert_marker: None,
            next_value: None,
            next_null: None,
            next_step_threshold: None,
            network_next_step: None,
            next_round: None,
            ..round
        }),
        publish,
    );
    let current = metrics.scrape();
    assert!(current.contains("rustaxa_pbft_snapshot_round 5\n"));
    assert!(!current.contains("kind=\"next_value\""));
    assert!(!current.contains("rustaxa_pbft_next_step_threshold"));
    assert!(!current.contains("rustaxa_pbft_network_next_step"));
    assert!(!current.contains("rustaxa_pbft_next_round_target"));
    assert!(!current.contains("rustaxa_pbft_quorum_marker"));
    assert!(!current.contains("phase=\"finish_polling\""));
}

#[test]
fn signal_capture_requires_local_access_and_explicit_enablement() {
    let registry = Arc::new(Metrics::default());
    let request = Request::builder()
        .uri("/diagnostics/validator-signals")
        .body(Bytes::new())
        .unwrap();
    assert_eq!(scrape(Arc::clone(&registry), &request, true).status(), 404);

    rustaxa_types::validator_signals::configure_capture();
    assert_eq!(scrape(Arc::clone(&registry), &request, false).status(), 404);
    let local = scrape(registry, &request, true);
    assert_eq!(local.status(), 200);
    assert_eq!(local.headers()["Cache-Control"], "no-store");
}
