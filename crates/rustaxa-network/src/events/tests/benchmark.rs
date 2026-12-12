use super::*;
use rustaxa_types::validator_signals::rpc::thread_cpu_ns;
use std::{hint::black_box, sync::Barrier, thread, time::Instant};

const PACKETS: usize = 100_000;
const PAYLOAD: &[u8] = &[7; 6_656];
const SLOTS: usize = 128;

fn check_bounds() {
    let store = PacketStore::new(32, 32).unwrap();
    let mut events = (0..32)
        .map(|_| store.store(source(), b"a").unwrap())
        .collect::<Vec<_>>();
    events.truncate(16);
    // The bounded scan stops before the first free slot.
    assert!(matches!(
        store.store(source(), b"a"),
        Err(StorePacketError::Reserve(_))
    ));
    assert!(matches!(
        store.store(source(), &[1; 17]),
        Err(StorePacketError::ByteLimit)
    ));
    assert_eq!(store.retained_bytes(), 16);
    let event = store.store(source(), b"a").unwrap();
    assert_eq!(event.dispatch(|_| false, |_, _| 1).unwrap(), None);
    drop(events);
    assert_eq!(store.retained_bytes(), 0);
}

struct Sample {
    start: Instant,
    end: Instant,
    cpu_ns: u64,
    packets: usize,
    bytes: usize,
    retries: usize,
}

fn worker(store: &Arc<PacketStore>, ready: &Barrier, count: usize, owned: bool) -> Sample {
    let packet = Bytes::from_static(PAYLOAD);
    let mut packets = 0;
    let mut bytes = 0;
    let mut retries = 0;
    ready.wait();
    let cpu = thread_cpu_ns().expect("thread CPU clock");
    let start = Instant::now();
    while packets < count && retries < count {
        let result = if owned {
            store.store_owned(source(), packet.clone())
        } else {
            store.store(source(), &packet)
        };
        let event = match result {
            Ok(event) => event,
            Err(StorePacketError::Reserve(_)) => {
                retries += 1;
                continue;
            }
            Err(error) => panic!("unexpected packet store failure: {error}"),
        };
        bytes += event
            .dispatch(|_| true, |_, data| black_box(data).len())
            .unwrap()
            .unwrap();
        packets += 1;
    }
    let end = Instant::now();
    let cpu_ns = thread_cpu_ns().expect("thread CPU clock") - cpu;
    Sample {
        start,
        end,
        cpu_ns,
        packets,
        bytes,
        retries,
    }
}

fn run_case(workers: usize, owned: bool) {
    let store = PacketStore::new(SLOTS, 64 * 1024 * 1024).unwrap();
    let ready = Barrier::new(workers);
    let samples = thread::scope(|scope| {
        let handles = (0..workers)
            .map(|_| scope.spawn(|| worker(&store, &ready, PACKETS / workers, owned)))
            .collect::<Vec<_>>();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect::<Vec<_>>()
    });
    let start = samples.iter().map(|s| s.start).min().unwrap();
    let end = samples.iter().map(|s| s.end).max().unwrap();
    let wall_ns = end.duration_since(start).as_nanos();
    let cpu_ns: u64 = samples.iter().map(|s| s.cpu_ns).sum();
    let packets: usize = samples.iter().map(|s| s.packets).sum();
    let bytes: usize = samples.iter().map(|s| s.bytes).sum();
    let retries: usize = samples.iter().map(|s| s.retries).sum();
    assert_eq!(packets, PACKETS);
    assert_eq!(bytes, PACKETS * PAYLOAD.len());
    assert_eq!(store.retained_bytes(), 0);

    // Filling every slot also checks retirement without the inspection feature.
    let events = (0..SLOTS)
        .map(|_| store.store(source(), PAYLOAD).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(store.retained_bytes(), SLOTS * PAYLOAD.len());
    for event in events {
        let matches = event
            .dispatch(|facts| facts == &source(), |_, data| data == PAYLOAD)
            .unwrap();
        assert_eq!(matches, Some(true));
    }
    assert_eq!(store.retained_bytes(), 0);
    let mode = if owned { "owned_static" } else { "copy" };
    let copied = if owned { 0 } else { bytes };
    println!("ARENA_WORK {mode}_{workers} bytes={bytes} copied={copied} retries={retries}");
    println!("STAGE arena_dispatch {mode}_{workers} {packets} {wall_ns} {cpu_ns}");
}

#[test]
#[ignore = "release packet store benchmark"]
fn stage_packet_arena() {
    check_bounds();
    for workers in [1, 4] {
        run_case(workers, true);
        run_case(workers, false);
    }
}
