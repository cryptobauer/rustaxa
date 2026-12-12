//! Separate packet storage limits by message family so data packets cannot
//! use control slots. The scheduler rotates among priority lanes in bounded
//! bursts and can skip a blocked source within a lane.

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, OnceLock},
    thread::{self, Thread},
};

use anyhow::Result;
use bytes::Bytes;
use rustaxa_types::validator_signals::{
    metrics_enabled,
    network::{PACKET_DEPTH, PACKET_PEAK},
};

use crate::{
    events::{NetworkEvent, PacketSource, PacketStore},
    packet::PacketType,
    telemetry::{PacketCapture, PacketCollector, PacketDispatch, PacketOutcome, priority},
};

const SLOTS: usize = 128;
pub(super) const CONTROL_BYTES: usize = 1024 * 1024;
const DATA_BYTES: usize = 64 * 1024 * 1024;
const PRIORITY_BURST: [usize; 3] = [4, 4, 3];

pub(super) struct PacketQueue {
    stores: [Arc<PacketStore>; 9],
    queues: Mutex<Queues>,
    scheduler: OnceLock<Thread>,
}

#[derive(Default)]
struct Queues {
    by_priority: [VecDeque<NetworkEvent>; 3],
    peak: [usize; 3],
    last_id: u64,
    priority: usize,
    served: usize,
}

impl PacketQueue {
    pub(super) fn new() -> Result<Self> {
        Ok(Self {
            stores: [
                PacketStore::new(SLOTS, CONTROL_BYTES)?,
                PacketStore::new(SLOTS, CONTROL_BYTES)?,
                PacketStore::new(SLOTS, CONTROL_BYTES)?,
                PacketStore::new(SLOTS, CONTROL_BYTES)?,
                PacketStore::new(SLOTS, DATA_BYTES)?,
                PacketStore::new(SLOTS, DATA_BYTES)?,
                PacketStore::new(SLOTS, DATA_BYTES)?,
                PacketStore::new(SLOTS, DATA_BYTES)?,
                PacketStore::new(SLOTS, DATA_BYTES)?,
            ],
            queues: Mutex::new(Queues::default()),
            scheduler: OnceLock::new(),
        })
    }

    pub(super) fn register_scheduler(&self) -> Result<()> {
        anyhow::ensure!(
            self.scheduler.set(thread::current()).is_ok(),
            "packet scheduler already registered"
        );
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn push(&self, source: PacketSource, payload: Bytes) -> Result<()> {
        self.push_observed(source, payload, None, None)
    }

    pub(super) fn push_observed(
        &self,
        source: PacketSource,
        payload: Bytes,
        collector: Option<&PacketCollector>,
        capture: Option<PacketCapture>,
    ) -> Result<()> {
        let packet_type = source.packet_type;
        let version = source.capability_version;
        let index = match packet_type {
            PacketType::StatusPacket => 0,
            PacketType::GetNextVotesSyncPacket => 1,
            PacketType::GetPillarVotesBundlePacket => 2,
            PacketType::GetPbftSyncPacket | PacketType::GetDagSyncPacket => 3,
            PacketType::PbftBlocksBundlePacket | PacketType::PbftSyncPacket => 4,
            PacketType::DagBlockPacket | PacketType::DagSyncPacket => 5,
            PacketType::VotePacket | PacketType::VotesBundlePacket => 6,
            PacketType::PillarVotePacket | PacketType::PillarVotesBundlePacket => 7,
            _ => 8,
        };
        let mut packet = match self.stores[index].store_owned(source, payload) {
            Ok(packet) => packet,
            Err(error) => {
                if let Some(collector) = collector {
                    collector.outcome_for(version, packet_type, PacketOutcome::QueueRejected);
                }
                if let Some(capture) = capture {
                    capture.reject(PacketOutcome::QueueRejected);
                }
                return Err(error.into());
            }
        };
        let priority = priority(packet_type);
        let mut capture = capture.map(Box::new);
        let mut queues = self.queues.lock().expect("packet scheduler lock");
        queues.last_id = queues
            .last_id
            .checked_add(1)
            .expect("scheduler packet IDs exhausted");
        packet.set_packet_id(queues.last_id);
        if let Some(capture) = &mut capture {
            capture.enqueued(queues.last_id);
        }
        packet.capture = capture;
        if metrics_enabled() {
            packet.dispatch_signal = Some(PacketDispatch::enqueue(packet_type, queues.last_id));
        }
        let queue = &mut queues.by_priority[priority];
        if let Some(collector) = collector {
            collector.admitted(packet.source(), queue.len() + 1);
        }
        let first_in_lane = queue.is_empty();
        queue.push_back(packet);
        let depth = queue.len();
        PACKET_DEPTH.set(priority, depth as u64);
        if depth > queues.peak[priority] {
            queues.peak[priority] = depth;
            PACKET_PEAK.set(priority, depth as u64);
        }
        drop(queues);
        if first_in_lane && let Some(scheduler) = self.scheduler.get() {
            scheduler.unpark();
        }
        Ok(())
    }

    pub(super) fn pop(
        &self,
        collector: Option<&PacketCollector>,
        ready: impl Fn(&PacketSource) -> bool,
    ) -> Option<NetworkEvent> {
        let mut queues = self.queues.lock().expect("packet scheduler lock");
        for _ in PRIORITY_BURST {
            let priority = queues.priority;
            let queue = &mut queues.by_priority[priority];
            let packet = queue
                .iter()
                .position(|event| ready(event.source()))
                .and_then(|position| queue.remove(position));
            if let Some(mut packet) = packet {
                if let Some(collector) = collector {
                    collector.set_depth(priority, queue.len());
                }
                PACKET_DEPTH.set(priority, queue.len() as u64);
                if let Some(signal) = packet.dispatch_signal.as_ref() {
                    signal.dequeue(priority);
                }
                if let Some(capture) = &mut packet.capture {
                    capture.dequeued();
                }
                queues.served += 1;
                if queues.served == PRIORITY_BURST[priority] {
                    queues.next_priority();
                }
                return Some(packet);
            }
            queues.next_priority();
        }
        queues.priority = 0;
        None
    }

    pub(super) fn len(&self) -> usize {
        self.queues
            .lock()
            .expect("packet scheduler lock")
            .by_priority
            .iter()
            .map(VecDeque::len)
            .sum()
    }

    #[cfg(any(test, feature = "packet_pipeline_bench"))]
    pub(super) fn retained_bytes(&self) -> usize {
        self.stores.iter().map(|store| store.retained_bytes()).sum()
    }

    #[cfg(feature = "packet_pipeline_bench")]
    pub(super) fn retained_slots(&self) -> usize {
        self.stores.iter().map(|store| store.retained_slots()).sum()
    }

    pub(super) fn clear(&self) {
        let mut queues = self.queues.lock().expect("packet scheduler lock");
        for (lane, queue) in queues.by_priority.iter_mut().enumerate() {
            queue.clear();
            PACKET_DEPTH.set(lane, 0);
        }
    }

    #[cfg(test)]
    pub(super) fn proposal_store(&self) -> Arc<PacketStore> {
        self.stores[4].clone()
    }
}

pub(super) fn fixed_width_control(packet: PacketType) -> bool {
    matches!(
        packet,
        PacketType::StatusPacket
            | PacketType::GetNextVotesSyncPacket
            | PacketType::GetPillarVotesBundlePacket
            | PacketType::GetPbftSyncPacket
    )
}

impl Queues {
    fn next_priority(&mut self) {
        self.priority = (self.priority + 1) % PRIORITY_BURST.len();
        self.served = 0;
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::mpsc, time::Duration};

    use rustaxa_types::{
        ethereum::NodeId,
        validator_signals::network::{
            PACKET_QUEUE, PACKET_RESIDENCE, PacketClass, QueueOutcome, queue_row,
        },
    };

    use crate::peers::{PeerRef, SessionId};

    use super::*;

    fn source(kind: PacketType) -> PacketSource {
        PacketSource {
            peer: PeerRef::new(NodeId::new([0x42; 64]), SessionId(1)),
            capability_version: 6,
            packet_type: kind,
            packet_id: 0,
        }
    }

    #[test]
    fn waiting_lanes_drain_and_keep_a_high_water_mark() {
        let queue = PacketQueue::new().unwrap();
        let observer = Arc::new(PacketCollector::default());
        let samples = PACKET_RESIDENCE.count(1);
        let vote = source(PacketType::VotePacket);
        let transaction = source(PacketType::TransactionPacket);

        for source in [&transaction, &vote] {
            queue
                .push_observed(
                    source.clone(),
                    Bytes::from_static(&[0xc0]),
                    Some(&observer),
                    observer.receive(source),
                )
                .unwrap();
        }
        let waiting = observer.snapshot();
        assert_eq!(waiting.queue_depth, [1, 1, 0]);
        assert_eq!(queue.queues.lock().unwrap().peak, [1, 1, 0]);
        let pause = Duration::from_millis(10);
        thread::sleep(pause);

        for expected in [vote, transaction] {
            let mut event = queue.pop(Some(&observer), |_| true).unwrap();
            assert_eq!(event.source().packet_type, expected.packet_type);
            event
                .take_dispatch_signal()
                .unwrap()
                .finish(PacketOutcome::DomainAccepted);
            event
                .take_capture()
                .unwrap()
                .finish(PacketOutcome::DomainAccepted);
        }
        assert!(queue.pop(Some(&observer), |_| true).is_none());
        let drained = observer.snapshot();
        assert_eq!(drained.queue_depth, [0, 0, 0]);
        assert_eq!(queue.queues.lock().unwrap().peak, [1, 1, 0]);
        assert_eq!(drained.traces.len(), 2);
        for trace in drained.traces {
            let queue_stage = trace
                .stages
                .iter()
                .find(|stage| stage.decision == "dequeued")
                .unwrap();
            assert!(Duration::from_micros(queue_stage.end_us - queue_stage.start_us) >= pause);
        }
        assert!(PACKET_RESIDENCE.count(1) > samples);
        assert_eq!(queue.retained_bytes(), 0);
    }

    #[test]
    fn queue_reservations_distinguish_slot_and_byte_limits() {
        let queue = PacketQueue::new().unwrap();
        let class = PacketClass::VoteRequest;
        let slot = queue_row(class, QueueOutcome::SlotLimit);
        let byte = queue_row(class, QueueOutcome::ByteLimit);
        let cancelled = queue_row(class, QueueOutcome::Cancelled);
        let (initial_slots, initial_bytes, initial_cancelled) = (
            PACKET_QUEUE.get(slot),
            PACKET_QUEUE.get(byte),
            PACKET_QUEUE.get(cancelled),
        );
        let request = source(PacketType::GetNextVotesSyncPacket);
        assert!(
            queue
                .push(request.clone(), Bytes::from(vec![0; CONTROL_BYTES + 1]))
                .is_err()
        );
        for _ in 0..SLOTS {
            queue
                .push(request.clone(), Bytes::from_static(&[0xc0]))
                .unwrap();
        }
        assert!(queue.push(request, Bytes::from_static(&[0xc0])).is_err());
        assert!(PACKET_QUEUE.get(slot) > initial_slots);
        assert!(PACKET_QUEUE.get(byte) > initial_bytes);
        queue.clear();
        assert!(PACKET_QUEUE.get(cancelled) >= initial_cancelled + SLOTS as u64);
        assert_eq!(queue.retained_bytes(), 0);
    }

    #[test]
    fn accepted_packet_wakes_the_scheduler() {
        let queue = Arc::new(PacketQueue::new().unwrap());
        let scheduler_queue = queue.clone();
        let (armed, ready) = mpsc::channel();
        let (send, woke) = mpsc::channel();
        let scheduler = thread::spawn(move || {
            scheduler_queue.register_scheduler().unwrap();
            armed.send(()).unwrap();
            thread::park();
            send.send(()).unwrap();
        });
        ready.recv().unwrap();
        queue
            .push(
                PacketSource {
                    peer: PeerRef::new(NodeId::new([0x42; 64]), SessionId(1)),
                    capability_version: 6,
                    packet_type: PacketType::DagBlockPacket,
                    packet_id: 0,
                },
                Bytes::from_static(&[0xc0]),
            )
            .unwrap();
        let result = woke.recv_timeout(Duration::from_secs(2));
        scheduler.thread().unpark();
        scheduler.join().unwrap();
        result.unwrap();
        assert_eq!(queue.len(), 1);
    }
}
