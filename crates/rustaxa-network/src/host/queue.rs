//! Bounded priority queues for packets received by authenticated session readers.

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

use anyhow::Result;
use bytes::Bytes;

use crate::{
    events::{NetworkEvent, PacketSource, PacketStore},
    packet::PacketType,
};

const SLOTS: usize = 128;
pub(super) const CONTROL_BYTES: usize = 1024 * 1024;
const DATA_BYTES: usize = 64 * 1024 * 1024;
const PRIORITY_BURST: [usize; 3] = [4, 4, 3];

pub(super) struct PacketQueue {
    stores: [Arc<PacketStore>; 9],
    queues: Mutex<Queues>,
}

#[derive(Default)]
struct Queues {
    by_priority: [VecDeque<NetworkEvent>; 3],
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
        })
    }

    pub(super) fn push(&self, source: PacketSource, payload: Bytes) -> Result<()> {
        let packet_type = source.packet_type;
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
        let mut packet = self.stores[index].store_owned(source, payload)?;
        let priority = match u8::from(packet_type) {
            1..=3 => 0,
            5..=7 => 1,
            _ => 2,
        };
        let mut queues = self.queues.lock().expect("packet scheduler lock");
        queues.last_id = queues
            .last_id
            .checked_add(1)
            .expect("scheduler packet IDs exhausted");
        packet.set_packet_id(queues.last_id);
        queues.by_priority[priority].push_back(packet);
        Ok(())
    }

    pub(super) fn pop(&self, ready: impl Fn(&PacketSource) -> bool) -> Option<NetworkEvent> {
        let mut queues = self.queues.lock().expect("packet scheduler lock");
        for _ in PRIORITY_BURST {
            let priority = queues.priority;
            let queue = &mut queues.by_priority[priority];
            let packet = queue
                .iter()
                .position(|event| ready(event.source()))
                .and_then(|position| queue.remove(position));
            if packet.is_some() {
                queues.served += 1;
                if queues.served == PRIORITY_BURST[priority] {
                    queues.next_priority();
                }
                return packet;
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

    #[cfg(test)]
    pub(super) fn retained_bytes(&self) -> usize {
        self.stores.iter().map(|store| store.retained_bytes()).sum()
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
