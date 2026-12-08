//! Checks authenticated socket writes and writer reservations.

use crate::transport::{Message, SessionConfig, node_id};
use rustaxa_types::validator_signals::network::{
    DEFERRED_RELAY_TIME, RelayClass, RelayPhase, RelayTiming, relay_row,
};

use super::*;

#[test]
fn refuses_jobs_and_payloads_above_limits() {
    assert!(check_capacity(MAX_DEFERRED_SYNC_WRITES, 0, 1, 1).is_err());
    assert!(check_capacity(0, 0, PACKET_LIMIT, PACKET_LIMIT).is_err());
    assert!(check_capacity(1, MAX_DEFERRED_BYTES - 1, 1, 2).is_err());
    assert!(check_capacity(1, MAX_DEFERRED_BYTES - 1, 1, 1).is_ok());
}

#[test]
fn reuses_worker_after_the_physical_result_is_taken() {
    let mut host = SocketHost::bind(HostConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        secret: [1; 32],
        max_peers: 1,
    })
    .unwrap();
    let address = host.address();
    let dial = thread::spawn(move || {
        let socket = TcpStream::connect(address).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let local = node_id(&SecretKey::from_byte_array(&[1; 32]).unwrap());
        let remote = SecretKey::from_byte_array(&[2; 32]).unwrap();
        Session::connect(socket, remote, local, &SessionConfig::default()).unwrap()
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    let peer = loop {
        assert!(Instant::now() < deadline, "socket handshake timed out");
        if let Some(HostEvent::Open(peer, _)) = host.poll().unwrap() {
            break peer;
        }
    };
    let (_, mut reader, _writer) = dial.join().unwrap().into_parts();
    let kind = PacketType::PbftSyncPacket;

    host.defer_sync_write(&peer, kind, vec![0xc0]).unwrap();
    assert_eq!(host.deferred_sync_usage(), (1, 1));
    assert!(host.idle_sync_writers.is_empty());
    let slow_before = DEFERRED_WRITES.get(WriterOutcome::Slow as usize);
    let recovered_before = DEFERRED_WRITES.get(WriterOutcome::Recovered as usize);
    let active = host.active.get_mut(&peer.node).unwrap();
    #[cfg(not(feature = "packet_pipeline_bench"))]
    let ActiveIo::Socket(socket) = &mut active.io;
    #[cfg(feature = "packet_pipeline_bench")]
    let socket = match &mut active.io {
        ActiveIo::Socket(socket) => socket,
        ActiveIo::Benchmark(_) => panic!("expected socket"),
    };
    socket.deferred.as_mut().unwrap().reservation.started -= SLOW_WRITE;
    host.observe_deferred_writes();
    assert!(DEFERRED_WRITES.get(WriterOutcome::Slow as usize) > slow_before);
    assert!(host.defer_sync_write(&peer, kind, vec![0xc0]).is_err());
    assert_eq!(
        host.take_deferred_sync_write(&peer, true)
            .unwrap()
            .unwrap()
            .outcome,
        PacketWriteOutcome::Written
    );
    assert!(matches!(
        reader.receive().unwrap().0,
        Message::Packet { packet_type, payload } if packet_type == kind && payload.as_ref() == [0xc0]
    ));
    assert_eq!(host.deferred_sync_usage(), (0, 0));
    assert!(DEFERRED_WRITES.get(WriterOutcome::Recovered as usize) > recovered_before);
    let thread_id = |host: &SocketHost| {
        assert_eq!(host.idle_sync_writers.len(), 1);
        host.idle_sync_writers[0]
            .thread
            .as_ref()
            .unwrap()
            .thread()
            .id()
    };
    let first = thread_id(&host);

    host.defer_sync_write(&peer, kind, vec![0xff]).unwrap();
    let rejected = host.take_deferred_sync_write(&peer, true).unwrap().unwrap();
    assert!(rejected.result.is_err());
    assert_eq!(rejected.outcome, PacketWriteOutcome::Rejected);
    assert!(host.is_live(&peer));
    assert_eq!(thread_id(&host), first);
    assert_eq!(host.deferred_sync_usage(), (0, 0));
    for (class, kind) in [
        (RelayClass::Vote, PacketType::VotePacket),
        (RelayClass::TransactionGossip, PacketType::TransactionPacket),
    ] {
        let wait = relay_row(class, RelayPhase::Wait);
        let write = relay_row(class, RelayPhase::Writing);
        let before = (
            DEFERRED_RELAY_TIME.count(wait),
            DEFERRED_RELAY_TIME.count(write),
        );
        let sample = RelayTiming::retain(class, 1).expect("Sample relay");
        let (outcome, result) = host.send_observed_with_status(&peer, kind, &[0xc0], Some(sample));
        result.unwrap();
        assert_eq!(outcome, Some(PacketWriteOutcome::Written));
        assert!(matches!(
            reader.receive().unwrap().0,
            Message::Packet { packet_type, payload } if packet_type == kind && payload.as_ref() == [0xc0]
        ));
        assert_eq!(DEFERRED_RELAY_TIME.count(wait), before.0 + 1);
        assert_eq!(DEFERRED_RELAY_TIME.count(write), before.1 + 1);
    }
    drop(host);
    assert!(reader.receive().is_err());
}
