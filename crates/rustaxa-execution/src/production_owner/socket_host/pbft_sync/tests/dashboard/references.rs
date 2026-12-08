use super::*;
use ethereum_types::H256;
use k256::ecdsa::signature::hazmat::PrehashSigner;
use rustaxa_network::telemetry::PacketObjectReference;

#[test]
fn dashboard_links_a_decoded_dag_block_before_admission() {
    use rustaxa_types::codec::rlp::{
        dag::encode_signed_dag_block, genesis::encode_default_genesis_vdf,
    };

    let directory = tempfile::tempdir().unwrap();
    let application =
        ProductionApplication::open_startup(fixture_startup(directory.path())).unwrap();
    let (host, collector) = start_dashboard_fixture(&application);
    let (mut remote, remote_peer) = connect_fixture_peer(&host, 2);
    advertise(
        &application.network_client(),
        &mut remote,
        &remote_peer,
        true,
        0,
    );
    wait_for(|| host.dashboard_peer_sample() == Some((1, Some(0))));

    let transaction = H256::repeat_byte(0x52);
    let block = encode_signed_dag_block(&rustaxa_types::DagBlock {
        pivot: H256::repeat_byte(0x51),
        level: 1,
        timestamp: 43,
        vdf: encode_default_genesis_vdf(),
        tips: Vec::new(),
        transactions: vec![transaction],
        signature: [0; 65],
        gas_estimation: 21_000,
    });
    let mut packet = rlp::RlpStream::new_list(2);
    packet.begin_list(0);
    packet.append_raw(&block, 1);
    remote
        .send(&remote_peer, PacketType::DagBlockPacket, &packet.out())
        .unwrap();
    wait_for(|| {
        collector
            .snapshot()
            .traces
            .iter()
            .any(|trace| trace.kind == "DagBlockPacket")
    });
    let snapshot = collector.snapshot();
    let trace = snapshot
        .traces
        .iter()
        .find(|trace| trace.kind == "DagBlockPacket")
        .unwrap();
    assert_ne!(trace.outcome, "domain_accepted");
    assert_eq!(
        trace.references,
        [
            PacketObjectReference::Dag(rustaxa_types::keccak256(&block).0),
            PacketObjectReference::Transaction(transaction.0),
        ],
    );
}

#[test]
fn dashboard_bounds_advertised_transaction_hashes() {
    let directory = tempfile::tempdir().unwrap();
    let application =
        ProductionApplication::open_startup(fixture_startup(directory.path())).unwrap();
    let (host, collector) = start_dashboard_fixture(&application);
    let (mut remote, remote_peer) = connect_fixture_peer(&host, 2);
    advertise(
        &application.network_client(),
        &mut remote,
        &remote_peer,
        true,
        0,
    );
    wait_for(|| host.dashboard_peer_sample() == Some((1, Some(0))));

    let mut packet = rlp::RlpStream::new_list(2);
    packet.begin_list(0);
    packet.begin_list(10);
    for index in [1, 1, 2, 3, 4, 5, 6, 7, 8, 9] {
        packet.append(&H256::repeat_byte(index));
    }
    remote
        .send(&remote_peer, PacketType::TransactionPacket, &packet.out())
        .unwrap();
    wait_for(|| {
        collector
            .snapshot()
            .traces
            .iter()
            .any(|trace| trace.kind == "TransactionPacket" && trace.outcome == "domain_accepted")
    });
    let snapshot = collector.snapshot();
    let trace = snapshot
        .traces
        .iter()
        .find(|trace| trace.kind == "TransactionPacket")
        .unwrap();
    assert_eq!(
        trace.references,
        (1..=8)
            .map(|index| PacketObjectReference::Transaction([index; 32]))
            .collect::<Vec<_>>(),
    );
    assert_eq!(trace.references_omitted, 1);
}

#[test]
fn dashboard_keeps_a_pbft_vote_target_without_a_matching_block() {
    use rustaxa_consensus::pbft::voting::validation::legacy_pbft_vote_signing_hash;

    let directory = tempfile::tempdir().unwrap();
    let application =
        ProductionApplication::open_startup(fixture_startup(directory.path())).unwrap();
    let (host, collector) = start_dashboard_fixture(&application);
    let (mut remote, remote_peer) = connect_fixture_peer(&host, 2);
    advertise(
        &application.network_client(),
        &mut remote,
        &remote_peer,
        true,
        0,
    );
    wait_for(|| host.dashboard_peer_sample() == Some((1, Some(0))));

    let period = 1;
    let target = H256::repeat_byte(0x42);
    let mut sortition = rlp::RlpStream::new_list(4);
    sortition
        .append(&period)
        .append(&1_u64)
        .append(&3_u64)
        .append(&vec![0_u8; 80]);
    let sortition = sortition.out().to_vec();
    let signing_hash = legacy_pbft_vote_signing_hash(target, &sortition);
    let key = k256::ecdsa::SigningKey::from_slice(&[0x31; 32]).unwrap();
    let (signature, recovery) = key.sign_prehash(signing_hash.as_bytes()).unwrap();
    let mut signature = signature.to_bytes().to_vec();
    signature.push(recovery.to_byte());

    let mut packet = rlp::RlpStream::new_list(2);
    packet
        .begin_list(3)
        .append(&target)
        .append(&sortition)
        .append(&signature);
    packet.append_empty_data();
    remote
        .send(&remote_peer, PacketType::VotePacket, &packet.out())
        .unwrap();
    wait_for(|| {
        collector
            .snapshot()
            .traces
            .iter()
            .any(|trace| trace.kind == "VotePacket")
    });
    let snapshot = collector.snapshot();
    let trace = snapshot
        .traces
        .iter()
        .find(|trace| trace.kind == "VotePacket")
        .unwrap();
    assert_eq!(
        trace.references,
        [PacketObjectReference::Pbft {
            period,
            hash: target.0,
        }],
    );
}

#[test]
fn dashboard_omits_references_for_malformed_pbft_sync() {
    use rustaxa_types::validator_signals::network::{
        OwnerPhase, PACKET_OWNER_TIME, PacketClass, owner_row, sample_packet,
    };

    let directory = tempfile::tempdir().unwrap();
    let application =
        ProductionApplication::open_startup(fixture_startup(directory.path())).unwrap();
    let (host, collector) = start_dashboard_fixture(&application);
    let client = application.network_client();
    let (mut remote, remote_peer) = connect_fixture_peer(&host, 2);
    advertise(&client, &mut remote, &remote_peer, true, 0);
    wait_for(|| host.dashboard_peer_sample() == Some((1, Some(0))));
    advertise(&client, &mut remote, &remote_peer, false, 20);
    wait_for(|| host.dashboard_peer_sample() == Some((1, Some(20))));
    assert!(
        host.with_worker(|worker| Ok(worker.sync_peer().is_some()))
            .unwrap()
    );

    // Only the initial status and period update are queued before these packets.
    let sampled_id = (3..).find(|&id| sample_packet(id)).unwrap();
    for _ in 3..sampled_id {
        advertise(&client, &mut remote, &remote_peer, false, 20);
    }
    let wait = owner_row(PacketClass::PbftSync, OwnerPhase::Wait);
    let active = owner_row(PacketClass::PbftSync, OwnerPhase::Active);
    let before = (
        PACKET_OWNER_TIME.count(wait),
        PACKET_OWNER_TIME.count(active),
    );

    remote
        .send(&remote_peer, PacketType::PbftSyncPacket, &[0xc0])
        .unwrap();
    wait_for(|| {
        collector
            .snapshot()
            .traces
            .iter()
            .any(|trace| trace.kind == "PbftSyncPacket" && trace.outcome == "domain_rejected")
    });
    let snapshot = collector.snapshot();
    let trace = snapshot
        .traces
        .iter()
        .find(|trace| trace.kind == "PbftSyncPacket")
        .unwrap();
    assert!(
        trace
            .stages
            .iter()
            .any(|stage| stage.to == "native_handler")
    );
    assert_eq!(trace.source.packet_id, sampled_id);
    assert!(PACKET_OWNER_TIME.count(wait) > before.0);
    assert!(PACKET_OWNER_TIME.count(active) > before.1);
    assert!(trace.references.is_empty());
    assert_eq!(trace.references_omitted, 0);
}
