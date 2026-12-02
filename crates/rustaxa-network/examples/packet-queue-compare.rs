//! Measures a burst through two bounded queues with the same source metadata.
use std::hint::black_box;
use std::time::{Duration, Instant};

use bytes::Bytes;
use rtrb::RingBuffer;
use rustaxa_network::{
    events::{PacketSource, PacketStore},
    packet::PacketType,
    peers::{PeerRef, SessionId},
};
use rustaxa_types::ethereum::NodeId;

fn measure<T>(
    name: &str,
    source: &PacketSource,
    payload: &[u8],
    burst: usize,
    rounds: usize,
    mut publish: impl FnMut(PacketSource, &[u8]) -> T,
    mut dispatch: impl FnMut(T),
) {
    let (mut producer, mut consumer) = RingBuffer::new(burst);
    let mut wait = Vec::with_capacity(burst * rounds);
    let start = Instant::now();
    for _ in 0..rounds {
        for _ in 0..burst {
            let packet = publish(source.clone(), black_box(payload));
            assert!(producer.push((Instant::now(), packet)).is_ok());
        }
        for _ in 0..burst {
            let (queued, packet) = consumer.pop().unwrap();
            wait.push(queued.elapsed());
            dispatch(packet);
        }
    }
    let elapsed = start.elapsed();
    wait.sort_unstable();
    let p95: Duration = wait[wait.len() * 95 / 100];
    println!(
        "{name:>5} {:>7} bytes × {:>2}  {:>9.0} packets/s  p95 wait {:>9} ns  peak payload {} B",
        payload.len(),
        burst,
        (rounds * burst) as f64 / elapsed.as_secs_f64(),
        p95.as_nanos(),
        payload.len() * burst
    );
}

fn main() {
    let source = PacketSource {
        peer: PeerRef::new(NodeId::new([1; 64]), SessionId(1)),
        capability_version: 5,
        packet_type: PacketType::TransactionPacket,
        packet_id: 0,
    };
    for size in [128, 4096, 1024 * 1024] {
        let payload = vec![7; size];
        for burst in [1, 32] {
            let rounds = if size < 1024 * 1024 { 4000 } else { 64 };
            let store = PacketStore::new(burst, size * burst).unwrap();
            measure(
                "arena",
                &source,
                &payload,
                burst,
                rounds,
                |source, payload| store.store(source, payload).unwrap(),
                |packet| {
                    packet
                        .dispatch(
                            |_| true,
                            |source, payload| {
                                black_box((source, payload));
                            },
                        )
                        .unwrap();
                },
            );
            assert_eq!(store.retained_bytes(), 0);
            measure(
                "bytes",
                &source,
                &payload,
                burst,
                rounds,
                |source, payload| (source, Bytes::copy_from_slice(payload)),
                |packet| {
                    black_box(&packet);
                },
            );
        }
    }
}
