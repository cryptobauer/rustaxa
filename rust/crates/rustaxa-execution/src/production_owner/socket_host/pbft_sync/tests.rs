//! Checks transport failure against the native PBFT sync lifecycle.

use super::*;
use rustaxa_config::{StartupVersion, resolve_existing_node};
use rustaxa_consensus::production_bootstrap::application_bootstrap_from_selected;
use std::path::Path;

#[test]
fn future_vote_sync_effect_failure_stops_started_generation() {
    let directory = tempfile::tempdir().unwrap();
    let fixtures =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/py/fixtures/node_configuration");
    let mut args = [
        format!(
            "--config={}",
            fixtures.join("qualified_devnet.toml").display()
        ),
        format!(
            "--genesis={}",
            fixtures.join("qualified_devnet_genesis.json").display()
        ),
        format!("--data-dir={}", directory.path().join("data").display()),
        format!(
            "--wallet={}",
            directory.path().join("wallet.json").display()
        ),
    ];
    let mut startup = resolve_existing_node(
        &mut args,
        directory.path().to_str().unwrap(),
        4,
        StartupVersion {
            schema_major: 1,
            schema_minor: 2,
            major: 1,
            minor: 14,
            patch: 1,
            network: 6,
        },
    )
    .unwrap()
    .unwrap();
    let (selected, _, _) = startup.take_production_startup().unwrap().into_parts();
    let application = application_bootstrap_from_selected(&selected)
        .unwrap()
        .bootstrap()
        .unwrap();
    let network = application.consensus_network_api_for_bridge();
    let query = application.consensus_query_api_for_bridge();
    let peer_id = [0x42; 64];
    let expected_payload = [0xc1, 10];
    let effect = NetworkEffect {
        effect_id: 1,
        source_payload_id: 1,
        transport_lane: 6,
        kind: NETWORK_EFFECT_KIND_REQUEST_SYNC,
        peer_id,
        packet_kind: PacketType::GetPbftSyncPacket as u32,
        payload_bytes: expected_payload.to_vec(),
        object_kind: 0,
        object_hash: [0; 32],
        sync_kind: NETWORK_SYNC_KIND_PBFT_CHAIN,
        sync_start: 10,
        reason_code: 0,
        dependency_id: 0,
        period: 0,
        round: 0,
    };

    let cases = [
        (
            "peer",
            NetworkEffect {
                peer_id: [0x43; 64],
                ..effect.clone()
            },
            false,
        ),
        (
            "period",
            NetworkEffect {
                sync_start: 11,
                ..effect.clone()
            },
            false,
        ),
        (
            "payload",
            NetworkEffect {
                payload_bytes: vec![0x80],
                ..effect.clone()
            },
            false,
        ),
        ("transport", effect, true),
    ];
    for (index, (case, effect, expect_send)) in cases.into_iter().enumerate() {
        let now_ms = 100 * (index as u64 + 1);
        let started = network
            .begin_pbft_sync(NetworkPbftSyncStartRequest {
                start: true,
                now_ms,
                local_pbft_synced_period: 9,
                local_pbft_chain_size: 9,
                candidates: vec![NetworkPbftSyncPeerCandidate {
                    peer_id,
                    pbft_chain_size: 20,
                    dag_level: 20,
                    is_light_node: false,
                    light_node_history: 0,
                    peer_dag_synced: true,
                    peer_dag_syncing: false,
                    dag_sync_allowed: true,
                }],
            })
            .unwrap();
        assert!(started.started, "{case}: {started:?}");
        assert_eq!(started.generation, index as u64 + 1, "{case}");
        assert_eq!(started.request_period, 10, "{case}");
        assert!(query.pbft_sync_status(now_ms).unwrap().active, "{case}");

        let mut send_count = 0;
        let result = execute_sync_effect(
            &mut send_count,
            &effect,
            &started,
            |send_count, payload| {
                *send_count += 1;
                assert_eq!(payload, expected_payload);
                anyhow::bail!("injected send failure");
            },
            |_, reason| {
                let stopped = network.apply_pbft_sync_command(NetworkPbftSyncCommandRequest {
                    kind: 2,
                    now_ms,
                    generation: started.generation,
                    peer_id: started.peer_id,
                    peer_session_id: 1,
                    source: NETWORK_PBFT_SYNC_SOURCE_ACTIVE,
                    reason,
                    sync_queue_size: 0,
                    syncing_period: 9,
                    finalized_period: 9,
                    remote_period: 0,
                    sync_level_size: 25,
                    retry_count: 0,
                    retry_delay_ms: 0,
                })?;
                assert!(stopped.accepted && stopped.stopped, "{case}: {stopped:?}");
                assert_eq!(stopped.generation, started.generation, "{case}");
                Ok(())
            },
        );
        let expected_error = if expect_send {
            "injected send failure"
        } else {
            "PBFT sync effect disagrees with its native generation"
        };
        assert_eq!(result.unwrap_err().to_string(), expected_error, "{case}");
        assert_eq!(send_count, usize::from(expect_send), "{case}");
        let status = query.pbft_sync_status(now_ms + 1).unwrap();
        assert!(!status.active, "{case}");
        assert_eq!(status.generation, started.generation, "{case}");
        assert_eq!(status.stop_count, index as u64 + 1, "{case}");
        assert_eq!(
            status.last_stop_reason, NETWORK_PBFT_SYNC_STOP_REASON_TRANSPORT_FAILED,
            "{case}"
        );
    }
}
