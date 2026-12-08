use super::*;
use crate::production_owner::test_capture::{CapturedEvent, Value, events};
use rustaxa_config::{StartupVersion, resolve_existing_node};
use rustaxa_consensus::network::service::NetworkIngressDecision;
use rustaxa_network::peers::SessionId;
use std::path::Path;
use tracing::Level;

#[test]
fn dag_sync_completion_releases_only_the_requested_period() {
    let mut dag = PeerDagState {
        pending_period: Some(6),
        ..PeerDagState::default()
    };
    dag.complete_request(5);
    assert_eq!(dag.pending_period, Some(6));
    dag.complete_request(6);
    assert_eq!(dag.pending_period, None);
}

#[test]
fn status_retries_missing_tip_repair_after_the_cooldown() {
    let mut dag = PeerDagState {
        synced: true,
        synced_at: Some(DagSyncStamp::now(5)),
        repair_needed: true,
        ..PeerDagState::default()
    };
    assert!(!dag.needs_sync_on_status(5));
    dag.synced = true;
    dag.synced_at = Some(DagSyncStamp {
        period: 5,
        time: Instant::now() - Duration::from_secs(DAG_SYNC_LIMIT_SECONDS + 1),
    });
    assert!(dag.needs_sync_on_status(5));

    dag.reset_synced(5);
    dag.pending_period = Some(6);
    assert!(!dag.needs_sync_on_status(5));
    dag.complete_request(6);
    assert!(dag.needs_sync_on_status(5));

    dag.synced = true;
    dag.synced_at = Some(DagSyncStamp {
        period: 5,
        time: Instant::now() - Duration::from_secs(DAG_SYNC_LIMIT_SECONDS + 1),
    });
    dag.repair_needed = false;
    assert!(!dag.needs_sync_on_status(5));
}

#[test]
fn a_new_finalized_period_allows_dag_repair_without_waiting_for_cooldown() {
    let mut dag = PeerDagState {
        synced: true,
        synced_at: Some(DagSyncStamp::now(5)),
        repair_needed: true,
        period_cooldown: true,
        ..PeerDagState::default()
    };
    let dependency = H256::repeat_byte(7);
    let suppressed = DAG_REPAIR.get(1);
    dag.observe_missing_references(5, H256::repeat_byte(8), vec![dependency]);
    dag.observe_missing_references(5, H256::repeat_byte(8), vec![dependency]);
    assert!(DAG_REPAIR.get(1) >= suppressed + 2);
    assert_eq!(dag.missing_references.len(), 1);
    assert!(!dag.needs_sync_on_status(5));
    assert!(dag.needs_sync_on_status(6));
    assert!(dag.sync_allowed(6));

    dag.reset_synced(6);
    dag.pending_period = Some(6);
    assert!(!dag.needs_sync_on_status(6));
    dag.complete_request(6);
    dag.synced = true;
    dag.synced_at = Some(DagSyncStamp::now(6));
    assert!(!dag.needs_sync_on_status(6));

    dag.repair_needed = false;
    assert!(!dag.needs_sync_on_status(7));
}

#[test]
fn advancing_the_period_does_not_bypass_an_older_peers_cooldown() {
    let mut dag = PeerDagState::new(false);
    dag.synced = true;
    dag.synced_at = Some(DagSyncStamp::now(5));
    dag.repair_needed = true;
    dag.reset_synced(6);
    assert!(dag.synced());
    assert!(!dag.sync_allowed(6));
    assert!(!dag.needs_sync_on_status(6));
}

#[test]
fn dag_sync_reports_accepted_blocks_and_successful_handoff() {
    let root = tempfile::tempdir().unwrap();
    let application = open_application(root.path());
    let settings = ProductionNetworkSettings {
        socket: host_config(1),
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
        metrics_enabled: false,
    };
    let host = ProductionNetworkHost::start(&application, settings).unwrap();
    let mut remote = SocketHost::bind(host_config(2)).unwrap();
    let mut guard = host.state.lock().unwrap();
    let worker = guard.as_mut().unwrap();
    assert!(worker.socket.dial(node_id(2), remote.address()).unwrap());
    let (peer, info, remote_peer) = connect(&mut worker.socket, &mut remote);
    let lane = info.version.into();
    worker.open(peer.clone(), info).unwrap();
    worker.socket.mark_ready(&peer).unwrap();
    remote.mark_ready(&remote_peer).unwrap();
    let state = worker.peers.get_mut(&peer.node).unwrap();
    state.ready = true;
    let period = worker
        .query
        .consensus_live_status()
        .unwrap()
        .finalized_chain_size;
    state.dag.pending_period = Some(period);
    let source = PacketSource {
        peer,
        capability_version: lane,
        packet_type: PacketType::DagSyncPacket,
        packet_id: 1,
    };

    let missing_tip = H256::repeat_byte(7);
    let resolved = DAG_REPAIR.get(2);
    worker
        .current_dag_peer_mut(&source.peer)
        .unwrap()
        .dag
        .track_missing(missing_tip, 10);
    let accepted = dag_events(|| {
        let mut report = report(NETWORK_INGRESS_STATUS_ACCEPTED, period, period);
        report.blocks = [7, 9].into_iter().map(admitted_block).collect();
        report.blocks[0].block_hash = missing_tip;
        worker
            .finish_dag_sync(&source, report, |_, _, _| panic!("unexpected PBFT handoff"))
            .unwrap();
    });
    assert!(DAG_REPAIR.get(2) > resolved);
    assert!(
        worker
            .current_dag_peer(&source.peer)
            .unwrap()
            .dag
            .missing_references
            .is_empty()
    );
    assert_eq!(accepted.len(), 1);
    assert_batch(&accepted[0], period, period, "accepted", Some(2));
    let state = worker.current_dag_peer(&source.peer).unwrap();
    assert_eq!(state.dag_level, 9);
    assert!(state.dag.synced());
    assert_eq!(state.dag.pending_period, None);

    let ahead = period + 2;
    let mut response = rlp::RlpStream::new_list(4);
    response.append(&period).append(&ahead);
    response.begin_list(0).begin_list(0);
    let response = response.out();

    let quiet = dag_events(|| {
        let mut stale = source.clone();
        stale.peer.session = SessionId(source.peer.session.0 + 1);
        worker.dag_sync_packet(&stale, &response).unwrap();
        assert_eq!(worker.current_dag_peer(&source.peer).unwrap().chain_size, 0);

        let error = worker
            .finish_dag_sync(
                &source,
                report(NETWORK_INGRESS_STATUS_DAG_SYNC_PERIOD_AHEAD, period, ahead),
                |_, _, packet_id| {
                    assert_eq!(packet_id, Some(source.packet_id));
                    anyhow::bail!("injected PBFT handoff failure")
                },
            )
            .unwrap_err();
        assert_eq!(error.to_string(), "injected PBFT handoff failure");
        assert!(worker.sync_peer().is_none());

        worker
            .finish_dag_sync(
                &source,
                report(NETWORK_INGRESS_STATUS_DAG_SYNC_LOCAL_STALE, period, period),
                |_, _, _| panic!("unexpected PBFT handoff"),
            )
            .unwrap();
    });
    assert!(quiet.is_empty());

    let handed_off = dag_events(|| worker.dag_sync_packet(&source, &response).unwrap());
    assert_eq!(handed_off.len(), 1);
    assert_batch(&handed_off[0], period, ahead, "pbft_handoff", None);
    assert_eq!(worker.sync_peer().unwrap().0, source.peer);
    assert!(dag_events(|| worker.dag_sync_packet(&source, &response).unwrap()).is_empty());

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < deadline, "PBFT sync request timed out");
        if let Some(HostEvent::Packet(packet)) = remote.poll().unwrap()
            && packet.source().packet_type == PacketType::GetPbftSyncPacket
        {
            break;
        }
    }
    let malformed = dag_events(|| worker.dag_sync_packet(&source, &[0x80]).unwrap());
    assert!(malformed.is_empty());
    assert!(!worker.socket.is_live(&source.peer));
}

fn report(status: u8, request_period: u64, response_period: u64) -> NetworkDagSyncIngressReport {
    NetworkDagSyncIngressReport {
        decision: NetworkIngressDecision {
            payload_id: 1,
            payload_accepted: true,
            routed: true,
            status,
            error_code: String::new(),
            queued_effect_count: 0,
            application_effect_id: 0,
        },
        request_period,
        response_period,
        blocks: Vec::new(),
        transactions: Vec::new(),
    }
}

fn admitted_block(block_level: u64) -> DagBlockIngressReport {
    DagBlockIngressReport {
        block_hash: Default::default(),
        block_level,
        accepted: true,
        duplicate: false,
        reject_code: 0,
        missing_dag_references: Vec::new(),
        observe_block: true,
        observation: None,
        gossip_block: false,
        block_rlp: Vec::new(),
    }
}

fn dag_events(run: impl FnOnce()) -> Vec<CapturedEvent> {
    events(run)
        .into_iter()
        .filter(|event| event.fields.get("event") == Some(&Value::Text("dag_sync_batch".into())))
        .collect()
}

fn assert_batch(
    event: &CapturedEvent,
    request_period: u64,
    response_period: u64,
    outcome: &str,
    block_count: Option<u64>,
) {
    assert_eq!(event.target, "rustaxa::sync");
    assert_eq!(event.level, Level::DEBUG);
    assert_eq!(
        event.fields["request_period"],
        Value::Number(request_period)
    );
    assert_eq!(
        event.fields["response_period"],
        Value::Number(response_period)
    );
    assert_eq!(event.fields["outcome"], Value::Text(outcome.into()));
    assert_eq!(
        event.fields.get("accepted_block_count"),
        block_count.map(Value::Number).as_ref()
    );
}

fn host_config(secret_byte: u8) -> HostConfig {
    HostConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        secret: [secret_byte; 32],
        max_peers: 1,
    }
}

fn node_id(secret_byte: u8) -> NodeId {
    let key = k256::ecdsa::SigningKey::from_bytes((&[secret_byte; 32]).into()).unwrap();
    let point = key.verifying_key().to_sec1_point(false);
    NodeId::new(point.as_bytes()[1..].try_into().unwrap())
}

fn connect(local: &mut SocketHost, remote: &mut SocketHost) -> (PeerRef, SessionInfo, PeerRef) {
    let mut local_open = None;
    let mut remote_open = None;
    let deadline = Instant::now() + Duration::from_secs(5);
    while local_open.is_none() || remote_open.is_none() {
        assert!(Instant::now() < deadline, "DAG peer handshake timed out");
        if local_open.is_none()
            && let Some(HostEvent::Open(peer, info)) = local.poll().unwrap()
        {
            local_open = Some((peer, info));
        }
        if remote_open.is_none()
            && let Some(HostEvent::Open(peer, _)) = remote.poll().unwrap()
        {
            remote_open = Some(peer);
        }
    }
    let (peer, info) = local_open.unwrap();
    (peer, info, remote_open.unwrap())
}

fn open_application(root: &Path) -> ProductionApplication {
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
    ProductionApplication::open_startup(*startup.take_production_startup().unwrap()).unwrap()
}

#[test]
fn repair_completion_requires_the_actual_missing_reference() {
    let mut dag = PeerDagState::new(true);
    let tip = H256::repeat_byte(1);
    dag.track_missing(tip, 10);
    dag.track_missing(tip, 20);
    assert_eq!(dag.missing_references.get(&tip), Some(&10));
    assert!(!dag.resolve_reference(H256::repeat_byte(2)));
    assert!(dag.resolve_reference(tip));
    assert!(!dag.resolve_reference(tip));
}
