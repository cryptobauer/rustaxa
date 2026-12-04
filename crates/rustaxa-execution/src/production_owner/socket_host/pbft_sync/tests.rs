//! Checks transport failure against the native PBFT sync lifecycle.

mod dashboard;

use super::*;
use crate::production_owner::test_capture::{Value, events};
use rustaxa_config::{ProductionStartup, StartupVersion, resolve_existing_node};
use rustaxa_consensus::production_bootstrap::application_bootstrap_from_selected;
use std::path::Path;

#[test]
fn future_vote_sync_effect_failure_stops_started_generation() {
    let directory = tempfile::tempdir().unwrap();
    let (selected, _, _) = fixture_startup(directory.path()).into_parts();
    let application = application_bootstrap_from_selected(&selected)
        .unwrap()
        .bootstrap()
        .unwrap();
    let network = application.network_api();
    let query = application.query_api();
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

#[test]
fn metrics_target_tracks_the_current_sync_source_and_ready_peers() {
    let directory = tempfile::tempdir().unwrap();
    let application =
        ProductionApplication::open_startup(fixture_startup(directory.path())).unwrap();
    let host = start_fixture_host(&application, true);
    let client = application.network_client();
    wait_for_sync_status(&host, false, None);

    let (mut first, first_peer) = connect_fixture_peer(&host, 2);
    advertise(&client, &mut first, &first_peer, true, 0);
    wait_for_sync_status(&host, false, Some(0));
    advertise(&client, &mut first, &first_peer, false, 20);
    wait_for_sync_status(&host, true, Some(20));

    let (mut replacement, replacement_peer) = connect_fixture_peer(&host, 3);
    advertise(&client, &mut replacement, &replacement_peer, true, 30);
    wait_for(|| host.ready_peers() == 2);
    wait_for_sync_status(&host, true, Some(20));
    advertise(&client, &mut first, &first_peer, false, 21);
    wait_for_sync_status(&host, true, Some(21));

    first.disconnect(&first_peer, USER_REASON);
    wait_for_sync_status(&host, true, Some(30));
    replacement.disconnect(&replacement_peer, USER_REASON);
    wait_for_sync_status(&host, false, None);
}

#[test]
fn native_status_promotes_authenticated_connections_to_usable_once() {
    let directory = tempfile::tempdir().unwrap();
    let application =
        ProductionApplication::open_startup(fixture_startup(directory.path())).unwrap();
    let host = start_fixture_host(&application, false);
    let client = application.network_client();
    let (mut socket, peer) = connect_fixture_peer(&host, 2);
    wait_for(|| host.connection_metrics_snapshot().inbound.authenticated == 1);
    assert_eq!(host.ready_peers(), 0);
    let authenticated = ConnectionDirectionMetrics {
        attempts: 1,
        authenticated: 1,
        ..Default::default()
    };
    assert_eq!(host.connection_metrics_snapshot().inbound, authenticated);

    advertise(&client, &mut socket, &peer, true, 0);
    wait_for(|| host.ready_peers() == 1);
    let admitted = ConnectionDirectionMetrics {
        usable: 1,
        ..authenticated
    };
    assert_eq!(host.connection_metrics_snapshot().inbound, admitted);
    assert_eq!(socket.connection_metrics().snapshot().outbound, admitted);

    advertise(&client, &mut socket, &peer, false, 0);
    socket.disconnect(&peer, USER_REASON);
    wait_for(|| host.ready_peers() == 0);
    host.stop_and_join();
    assert_eq!(host.connection_metrics_snapshot().inbound, admitted);
}

#[test]
fn first_admission_still_counts_when_the_socket_closes_before_the_ready_sample() {
    let directory = tempfile::tempdir().unwrap();
    let application =
        ProductionApplication::open_startup(fixture_startup(directory.path())).unwrap();
    let host = start_fixture_host(&application, false);
    let client = application.network_client();
    let (mut remote, peer) = connect_fixture_peer(&host, 2);
    wait_for(|| {
        let state = host.state.lock().unwrap();
        !state.as_ref().unwrap().peers.is_empty()
    });

    let mut state = host.state.lock().unwrap();
    let worker = state.as_mut().unwrap();
    advertise(&client, &mut remote, &peer, true, 0);
    let deadline = Instant::now() + Duration::from_secs(5);
    let packet = loop {
        assert!(
            Instant::now() < deadline,
            "Timed out waiting for the initial status"
        );
        if let Some(HostEvent::Packet(packet)) = worker.socket.poll().unwrap() {
            assert_eq!(packet.source().packet_type, PacketType::StatusPacket);
            break packet;
        }
    };
    let session = packet.source().peer.clone();
    let reported = events(|| {
        worker.dispatch(packet).unwrap();
        assert_eq!(host.connection_metrics_snapshot().inbound.usable, 1);
        assert!(worker.peers[&session.node].ready);
        worker.socket.disconnect(&session, USER_REASON);
        assert!(!worker.socket.is_live(&session));
        assert_eq!(host.ready_peers(), 0);

        let now = Instant::now();
        let no_snapshot = || panic!("startup counters requested after admission");
        worker.peer_log.observe(0, now, no_snapshot);
        worker
            .peer_log
            .observe(0, now + Duration::from_secs(30), no_snapshot);
    });
    let [admitted, lost] = reported
        .iter()
        .filter(|event| event.level <= tracing::Level::INFO)
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    assert_eq!(
        admitted.fields["event"],
        Value::Text("first_usable_peer".into())
    );
    assert_eq!(admitted.fields["peer_count"], Value::Number(1));
    assert_eq!(lost.fields["event"], Value::Text("all_peers_lost".into()));
    assert_eq!(lost.fields["peer_count"], Value::Number(0));
    assert_eq!(lost.fields["disconnected_ms"], Value::Number(30_000));
}

#[test]
fn sync_metrics_count_one_due_retry_and_one_terminal_result_per_batch() {
    let directory = tempfile::tempdir().unwrap();
    let application =
        ProductionApplication::open_startup(fixture_startup(directory.path())).unwrap();
    let host = start_fixture_host(&application, true);
    let initial = host.sync_metrics_snapshot().unwrap();
    assert_eq!(initial.retries, [0, 0]);
    assert_eq!(initial.batch_duration.count(), 0);

    let client = application.network_client();
    let (mut socket, peer) = connect_fixture_peer(&host, 2);
    advertise(&client, &mut socket, &peer, true, 0);
    wait_for_sync_status(&host, false, Some(0));
    advertise(&client, &mut socket, &peer, false, 20);
    wait_for_sync_status(&host, true, Some(20));

    let mut state = host.state.lock().unwrap();
    let worker = state.as_mut().unwrap();
    application
        .inner
        .application
        .with_finalized_state(None, |_, _| {
            let session = worker.sync_session.as_ref().unwrap();
            worker.sync_command(0, session)?;
            worker.sync_command(1, session)?;
            worker.continue_sync(Retry::Continue(0), Some(20), None, Some(123))
        })
        .unwrap()
        .unwrap();
    let pending = worker.sync_session.as_ref().unwrap().retry.unwrap();
    assert!(matches!(pending.retry, Retry::Continue(0)));
    assert_eq!(pending.remote_period, Some(20));
    assert_eq!(pending.source_id, Some(123));
    assert_eq!(host.sync_metrics_snapshot().unwrap().retries, [0, 0]);

    let due = Instant::now() + SYNC_RETRY;
    worker.sync_session.as_mut().unwrap().retry = Some(PendingRetry {
        due,
        retry: Retry::Complete,
        remote_period: None,
        source_id: None,
    });
    worker.retry_sync(due - SYNC_RETRY).unwrap();
    worker.retry_sync(due - Duration::from_nanos(1)).unwrap();
    let before = host.sync_metrics_snapshot().unwrap();
    assert_eq!(before.retries, [0, 0]);
    assert_eq!(before.batch_duration.count(), 0);

    let unavailable = application
        .inner
        .application
        .with_finalized_state(None, |_, _| Ok(worker.retry_sync(due).unwrap_err()))
        .unwrap()
        .unwrap();
    assert!(matches!(
        unavailable.downcast_ref::<rustaxa_storage::StorageCoordinationError>(),
        Some(rustaxa_storage::StorageCoordinationError::ReadUnavailable)
    ));
    let pending = worker
        .sync_session
        .as_ref()
        .unwrap()
        .retry
        .expect("busy read must preserve the queued sync retry");
    assert!(matches!(pending.retry, Retry::Complete));
    assert_eq!(host.sync_metrics_snapshot().unwrap().retries, [0, 0]);
    worker.retry_sync(pending.due).unwrap();
    worker.retry_sync(pending.due).unwrap();
    worker.retry_sync(pending.due + SYNC_RETRY).unwrap();
    let after = host.sync_metrics_snapshot().unwrap();
    assert_eq!(after.retries, [1, 0]);
    assert_eq!(after.batches[SyncBatchOutcome::Completed as usize], 1);
    assert_eq!(after.batches.iter().sum::<u64>(), 1);
    assert_eq!(after.batch_duration.count(), 1);
    assert!(after.batch_duration.sum_seconds() > 0.0);
    drop(state);

    socket.disconnect(&peer, USER_REASON);
    wait_for_sync_status(&host, false, None);
    let after_disconnect = host.sync_metrics_snapshot().unwrap();
    assert_eq!(after_disconnect.retries, [1, 0]);
    assert_eq!(
        after_disconnect.batches[SyncBatchOutcome::Disconnected as usize],
        1
    );
    assert_eq!(after_disconnect.batches.iter().sum::<u64>(), 2);
    assert_eq!(after_disconnect.batch_duration.count(), 2);
}

#[test]
fn disabled_sync_metrics_leave_catch_up_logging_status_available() {
    let directory = tempfile::tempdir().unwrap();
    let application =
        ProductionApplication::open_startup(fixture_startup(directory.path())).unwrap();
    let host = start_fixture_host(&application, false);
    let client = application.network_client();
    let (mut socket, peer) = connect_fixture_peer(&host, 2);
    advertise(&client, &mut socket, &peer, true, 0);
    wait_for(|| host.ready_peers() == 1);
    advertise(&client, &mut socket, &peer, false, 20);
    wait_for(|| host.sync_target_period() == Some(20));

    let status = host.metrics_status();
    assert!(!status.sync_status_available);
    assert_eq!(status.sync_target_period, None);
    assert!(host.sync_metrics_snapshot().is_none());
}

#[test]
fn worker_stop_makes_packet_queue_and_sync_status_unavailable() {
    let directory = tempfile::tempdir().unwrap();
    let application =
        ProductionApplication::open_startup(fixture_startup(directory.path())).unwrap();
    let host = start_fixture_host(&application, true);
    let client = application.network_client();
    let (mut socket, peer) = connect_fixture_peer(&host, 2);
    advertise(&client, &mut socket, &peer, true, 0);
    wait_for_sync_status(&host, false, Some(0));
    advertise(&client, &mut socket, &peer, false, 20);
    wait_for_sync_status(&host, true, Some(20));
    assert!(host.metrics_status().packet_queue_available);

    host.stop_and_join();

    let status = host.metrics_status();
    assert!(!status.packet_queue_available);
    assert!(!status.sync_status_available);
    assert!(!status.sync_active);
    assert_eq!(status.sync_target_period, None);
}

fn start_fixture_host(
    application: &ProductionApplication,
    metrics_enabled: bool,
) -> ProductionNetworkHost {
    ProductionNetworkHost::start(
        application,
        fixture_host_settings(fixture_socket_config(1), metrics_enabled),
    )
    .unwrap()
}

fn fixture_host_settings<S>(socket: S, metrics_enabled: bool) -> ProductionNetworkSettings<S> {
    ProductionNetworkSettings {
        socket,
        transaction_interval: Duration::from_secs(60),
        peer_blacklist_timeout: Duration::ZERO,
        disable_peer_blacklist: true,
        transaction_cache_size: 1_000,
        chain_id: 841,
        wallet_secrets: Vec::new(),
        vote_accepting_periods: 1,
        vote_accepting_rounds: 5,
        vote_accepting_steps: 0,
        sync_level_size: 25,
        pressure: PressureConfig::default(),
        discovery: None,
        public_observations: false,
        metrics_enabled,
    }
}

fn fixture_socket_config(secret: u8) -> HostConfig {
    HostConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        secret: [secret; 32],
        max_peers: 2,
    }
}

fn connect_fixture_peer(host: &ProductionNetworkHost, secret: u8) -> (SocketHost, PeerRef) {
    let key = k256::ecdsa::SigningKey::from_bytes((&[1; 32]).into()).unwrap();
    let point = key.verifying_key().to_encoded_point(false);
    let node = NodeId::new(point.as_bytes()[1..].try_into().unwrap());
    let mut socket = SocketHost::bind(fixture_socket_config(secret)).unwrap();
    assert!(socket.dial(node, host.address()).unwrap());
    let mut peer = None;
    wait_for(|| {
        if let Some(HostEvent::Open(connected, _)) = socket.poll().unwrap() {
            socket.mark_ready(&connected).unwrap();
            peer = Some(connected);
        }
        peer.is_some()
    });
    (socket, peer.unwrap())
}

fn advertise(
    client: &ProductionNetworkClient,
    socket: &mut SocketHost,
    peer: &PeerRef,
    initial: bool,
    period: u64,
) {
    let status = client
        .build_status_packet(NetworkStatusPacketBuildRequest {
            initial,
            local_pbft_chain_size: period,
            local_pbft_round: 1,
            local_dag_level: period,
        })
        .unwrap();
    socket
        .send(peer, PacketType::StatusPacket, &status.packet_rlp)
        .unwrap();
}

fn wait_for_sync_status(host: &ProductionNetworkHost, active: bool, target: Option<u64>) {
    wait_for(|| {
        let status = host.metrics_status();
        status.sync_status_available
            && status.sync_active == active
            && status.sync_target_period == target
    });
}

fn wait_for(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !condition() {
        assert!(
            Instant::now() < deadline,
            "Timed out waiting for network status"
        );
        thread::sleep(Duration::from_millis(2));
    }
}

fn fixture_startup(root: &Path) -> ProductionStartup {
    let fixtures =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/node_configuration");
    let mut args = [
        format!(
            "--config={}",
            fixtures.join("qualified_devnet.toml").display()
        ),
        format!(
            "--genesis={}",
            fixtures.join("qualified_devnet_genesis.json").display()
        ),
        format!("--data-dir={}", root.join("data").display()),
        format!("--wallet={}", root.join("wallet.json").display()),
    ];
    let mut startup = resolve_existing_node(
        &mut args,
        root.to_str().unwrap(),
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
    *startup.take_production_startup().unwrap()
}
