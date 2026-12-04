//! Checks dashboard packet observations through the native network worker.

use super::*;
use crate::production_owner::socket_host::packet_observation::DispatchObservation;

mod references;

#[test]
fn dashboard_samples_ready_peers_and_native_rejection_without_metrics() {
    let directory = tempfile::tempdir().unwrap();
    let application =
        ProductionApplication::open_startup(fixture_startup(directory.path())).unwrap();
    let collector = Arc::new(PacketCollector::default());
    let keys = ProductionNodeKeys::from_legacy_keys(vec![Zeroizing::new([1; 32])]).unwrap();
    let socket = SocketSettings {
        listen: "127.0.0.1:0".parse().unwrap(),
        max_peers: 2,
    };
    let host = ProductionNetworkHost::start_with_keys_and_observers(
        &application,
        fixture_host_settings(socket, false),
        Arc::new(keys),
        ProductionNetworkObservers {
            packets: Some(collector.clone()),
            dag: None,
        },
    )
    .unwrap();
    let client = application.network_client();
    wait_for(|| host.dashboard_peer_sample() == Some((0, None)));
    assert!(host.sync_metrics_snapshot().is_none());

    let (mut first, first_peer) = connect_fixture_peer(&host, 2);
    advertise(&client, &mut first, &first_peer, true, 0);
    wait_for(|| host.dashboard_peer_sample() == Some((1, Some(0))));

    first
        .send(&first_peer, PacketType::DagBlockPacket, &[0xc0])
        .unwrap();
    wait_for(|| {
        collector.snapshot().traces.iter().any(|trace| {
            trace.kind == "DagBlockPacket"
                && trace.outcome == "domain_malformed"
                && trace.stages.iter().any(|stage| stage.to == "dag_admission")
                && trace
                    .stages
                    .iter()
                    .any(|stage| stage.decision == "session_disconnect_requested")
        })
    });
    let snapshot = collector.snapshot();
    let malformed = snapshot
        .traces
        .iter()
        .find(|trace| trace.kind == "DagBlockPacket")
        .unwrap();
    assert!(malformed.references.is_empty());
    let row = snapshot
        .rows
        .iter()
        .find(|row| row.kind == "DagBlockPacket" && row.version == 6)
        .unwrap();
    assert_eq!(row.outcomes["session_disconnect_requested"], 1);
    wait_for(|| host.dashboard_peer_sample() == Some((0, None)));

    let (mut second, second_peer) = connect_fixture_peer(&host, 3);
    advertise(&client, &mut second, &second_peer, true, 20);
    wait_for(|| host.dashboard_peer_sample() == Some((1, Some(20))));
    assert_eq!(host.metrics_status().sync_target_period, None);
    host.stop_and_join();
    assert_eq!(host.dashboard_peer_sample(), None);
}

#[test]
fn ready_peer_survives_a_busy_read_during_periodic_status() {
    let directory = tempfile::tempdir().unwrap();
    let application =
        ProductionApplication::open_startup(fixture_startup(directory.path())).unwrap();
    let (host, collector) = start_dashboard_fixture(&application);
    let (mut remote, remote_peer) = connect_fixture_peer(&host, 2);
    let client = application.network_client();
    advertise(&client, &mut remote, &remote_peer, true, 0);
    wait_for(|| host.dashboard_peer_sample() == Some((1, Some(0))));

    host.with_worker(|worker| {
        advertise(&client, &mut remote, &remote_peer, false, 0);
        let packet = next_fixture_packet(worker);
        let peer = packet.source().peer.clone();
        application
            .inner
            .application
            .with_finalized_state(None, |_, _| worker.dispatch(packet))?
            .expect("fixture has a finalized checkpoint");
        assert!(worker.socket.is_live(&peer));
        assert!(worker.peers[&peer.node].ready);
        Ok(())
    })
    .unwrap();

    advertise(&client, &mut remote, &remote_peer, false, 1);
    wait_for(|| host.dashboard_peer_sample() == Some((1, Some(1))));
    let snapshot = collector.snapshot();
    let status = snapshot
        .rows
        .iter()
        .find(|row| row.kind == "StatusPacket" && row.version == 6)
        .unwrap();
    assert_eq!(status.outcomes.get("dispatch_query_error"), Some(&1));
    assert!(!status.outcomes.contains_key("session_disconnect_requested"));
    host.stop_and_join();
}

#[test]
fn dashboard_records_dispatch_handler_error_and_recovers() {
    let directory = tempfile::tempdir().unwrap();
    let application =
        ProductionApplication::open_startup(fixture_startup(directory.path())).unwrap();
    let (host, collector) = start_dashboard_fixture(&application);
    let (mut remote, remote_peer) = connect_fixture_peer(&host, 2);
    let client = application.network_client();

    let source = host
        .with_worker(|worker| {
            let source = worker.peers.values().next().unwrap().session.clone();
            // The transport still owns this authenticated session. Remove its handler state
            // to exercise the existing status-handler error deterministically.
            worker.peers.remove(&source.node).unwrap();
            advertise(&client, &mut remote, &remote_peer, true, 0);
            let packet = next_fixture_packet(worker);
            assert_eq!(packet.source().peer, source);
            assert_eq!(
                worker.dispatch(packet).unwrap_err().to_string(),
                "status without a session"
            );
            Ok(source)
        })
        .unwrap();
    let observed = collector.snapshot();
    let trace = observed
        .traces
        .iter()
        .find(|trace| trace.outcome == "handler_error")
        .unwrap();
    assert!(trace.complete);
    assert_eq!(trace.source.peer, source);
    assert!(
        trace
            .stages
            .iter()
            .any(|stage| { stage.to == "native_handler" && stage.decision == "handler_error" })
    );
    assert!(
        trace
            .stages
            .iter()
            .any(|stage| stage.decision == "session_disconnect_requested")
    );
    let row = observed
        .rows
        .iter()
        .find(|row| row.kind == "StatusPacket" && row.version == 6)
        .unwrap();
    assert_eq!(row.outcomes["handler_error"], 1);
    assert!(!row.outcomes.contains_key("domain_malformed"));

    if let Some(path) = std::env::var_os("RUSTAXA_DASHBOARD_HANDLER_TRACE") {
        let stages: Vec<_> = trace
            .stages
            .iter()
            .map(|stage| {
                serde_json::json!({
                    "from":stage.from, "to":stage.to, "decision":stage.decision,
                    "start_us":stage.start_us, "end_us":stage.end_us, "parent":stage.parent,
                })
            })
            .collect();
        let value = serde_json::json!({
            "id":format!("dispatch-test:{}:{}", source.session.0, trace.source.packet_id),
            "peer":format!("0x{}", hex::encode(source.node.0.0)),
            "session":source.session.0.to_string(), "packet_id":trace.source.packet_id.to_string(),
            "kind":trace.kind, "version":trace.source.capability_version,
            "priority":trace.priority, "outcome":trace.outcome, "complete":trace.complete,
            "stages":stages,
        });
        std::fs::write(path, serde_json::to_vec_pretty(&value).unwrap()).unwrap();
    }

    let (mut replacement, replacement_peer) = connect_fixture_peer(&host, 2);
    advertise(&client, &mut replacement, &replacement_peer, true, 0);
    wait_for(|| host.dashboard_peer_sample() == Some((1, Some(0))));
}

#[test]
fn dashboard_outbound_keeps_the_exact_destination_after_replacement() {
    let directory = tempfile::tempdir().unwrap();
    let application =
        ProductionApplication::open_startup(fixture_startup(directory.path())).unwrap();
    let (host, collector) = start_dashboard_fixture(&application);
    let (mut remote, remote_peer) = connect_fixture_peer(&host, 2);
    let client = application.network_client();
    advertise(&client, &mut remote, &remote_peer, true, 0);
    wait_for(|| host.dashboard_peer_sample() == Some((1, Some(0))));
    let old = host
        .with_worker(|worker| {
            let old = worker.peers.values().next().unwrap().session.clone();
            worker.socket.disconnect(&old, USER_REASON);
            Ok(old)
        })
        .unwrap();
    wait_for(|| host.dashboard_peer_sample() == Some((0, None)));

    let (mut replacement, replacement_peer) = connect_fixture_peer(&host, 2);
    advertise(&client, &mut replacement, &replacement_peer, true, 0);
    wait_for(|| host.dashboard_peer_sample() == Some((1, Some(0))));
    let current = host
        .with_worker(|worker| {
            let current = worker.peers.values().next().unwrap().session.clone();
            assert_eq!(current.node, old.node);
            assert_ne!(current.session, old.session);
            replacement.send(
                &replacement_peer,
                PacketType::GetDagSyncPacket,
                &[0xc2, 0x80, 0xc0],
            )?;
            let mut packet = next_fixture_packet(worker);
            let id = packet.source().packet_id;
            let mut observation = DispatchObservation::default();
            observation.capture = packet.take_capture();
            assert!(observation.capture.is_some());

            observation.send(
                &mut worker.socket,
                id + 1,
                &current,
                PacketType::DagSyncPacket,
                &[0xc0],
            )?;
            assert!(
                observation
                    .send(
                        &mut worker.socket,
                        id,
                        &old,
                        PacketType::DagSyncPacket,
                        &[0xc0]
                    )
                    .is_err()
            );
            // The host finds the live writer, which rejects malformed local output.
            assert!(
                observation
                    .send(
                        &mut worker.socket,
                        id,
                        &current,
                        PacketType::DagSyncPacket,
                        &[0xc1]
                    )
                    .is_err()
            );
            observation.correlate_egress(id + 2, Some(id));
            observation.send(
                &mut worker.socket,
                id + 2,
                &current,
                PacketType::DagSyncPacket,
                &[0xc0],
            )?;
            observation
                .capture
                .take()
                .unwrap()
                .finish(PacketOutcome::DomainAccepted);
            Ok(current)
        })
        .unwrap();

    let observed = collector.snapshot();
    let trace = observed
        .traces
        .iter()
        .find(|trace| trace.kind == "GetDagSyncPacket")
        .unwrap();
    let sends: Vec<_> = trace
        .stages
        .iter()
        .filter_map(|stage| {
            stage
                .outbound
                .as_ref()
                .map(|target| (stage.decision, target))
        })
        .collect();
    assert_eq!(sends.len(), 3);
    assert_eq!(sends[0].0, "socket_destination_expired");
    assert_eq!(sends[0].1.peer, old);
    assert_eq!(sends[1].0, "socket_write_rejected");
    assert_eq!(sends[1].1.peer, current);
    assert_eq!(sends[2].0, "socket_write_succeeded");
    assert_eq!(sends[2].1.peer, current);
    assert!(
        sends
            .iter()
            .all(|(_, target)| target.kind == PacketType::DagSyncPacket)
    );
    let row = observed
        .rows
        .iter()
        .find(|row| row.kind == "DagSyncPacket" && row.version == 6)
        .unwrap();
    assert_eq!(row.outbound, 2);
}

fn start_dashboard_fixture(
    application: &ProductionApplication,
) -> (ProductionNetworkHost, Arc<PacketCollector>) {
    let collector = Arc::new(PacketCollector::default());
    let keys = ProductionNodeKeys::from_legacy_keys(vec![Zeroizing::new([1; 32])]).unwrap();
    let socket = SocketSettings {
        listen: "127.0.0.1:0".parse().unwrap(),
        max_peers: 2,
    };
    let host = ProductionNetworkHost::start_with_keys_and_observers(
        application,
        fixture_host_settings(socket, false),
        Arc::new(keys),
        ProductionNetworkObservers {
            packets: Some(collector.clone()),
            dag: None,
        },
    )
    .unwrap();
    (host, collector)
}

fn next_fixture_packet(worker: &mut Worker) -> NetworkEvent {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < deadline, "fixture packet timed out");
        if let Some(HostEvent::Packet(packet)) = worker.socket.poll().unwrap() {
            return packet;
        }
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn dashboard_links_status_triggered_sync_and_counts_timer_writes_separately() {
    let directory = tempfile::tempdir().unwrap();
    let application =
        ProductionApplication::open_startup(fixture_startup(directory.path())).unwrap();
    let (host, collector) = start_dashboard_fixture(&application);
    let client = application.network_client();
    let (mut remote, remote_peer) = connect_fixture_peer(&host, 2);
    advertise(&client, &mut remote, &remote_peer, true, 0);
    wait_for(|| host.dashboard_peer_sample() == Some((1, Some(0))));
    for _ in 0..15 {
        advertise(&client, &mut remote, &remote_peer, false, 0);
    }
    advertise(&client, &mut remote, &remote_peer, false, 20);
    wait_for(|| {
        collector.snapshot().traces.iter().any(|trace| {
            trace.kind == "StatusPacket"
                && trace.stages.iter().any(|stage| {
                    stage.decision == "socket_write_succeeded"
                        && stage.outbound.as_ref().is_some_and(|send| {
                            send.kind == PacketType::GetPbftSyncPacket
                                && send.peer == trace.source.peer
                        })
                })
        })
    });
    host.with_worker(|worker| worker.request_sync_period(1, None))
        .unwrap();
    let observed = collector.snapshot();
    let row = observed
        .rows
        .iter()
        .find(|row| row.kind == "GetPbftSyncPacket" && row.version == 6)
        .unwrap();
    assert_eq!(row.outbound, 2);
    let related = observed
        .traces
        .iter()
        .flat_map(|trace| &trace.stages)
        .filter(|stage| {
            stage
                .outbound
                .as_ref()
                .is_some_and(|destination| destination.kind == PacketType::GetPbftSyncPacket)
        })
        .count();
    assert_eq!(related, 1);
}
