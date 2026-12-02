//! Capability-relative packet identifiers for tarcap ingress.

use num_enum::{IntoPrimitive, TryFromPrimitive};
use rlp::Rlp;

#[derive(Debug, Clone, Copy, Eq, PartialEq, IntoPrimitive, TryFromPrimitive)]
#[repr(u8)]
/// Wire-compatible packet type identifiers.
pub enum PacketType {
    /// Marker for the start of consensus packets with high processing priority.
    HighPriorityPackets,
    /// Vote payload; may also contain an optional PBFT block.
    VotePacket,
    /// Request for the next votes needed during vote synchronization.
    GetNextVotesSyncPacket,
    /// Bundle of votes sent during synchronization.
    VotesBundlePacket,

    /// Marker for the start of standard packets with medium processing priority.
    MidPriorityPackets,
    /// DAG block propagation payload.
    DagBlockPacket,
    /// DAG sync payload, including ad-hoc sync when blocks miss tips or pivot.
    DagSyncPacket,
    /// Transaction propagation payload.
    TransactionPacket,

    /// Marker for the start of non-critical packets with low processing priority.
    LowPriorityPackets,
    /// Peer status exchange payload.
    StatusPacket,
    /// Request for PBFT synchronization data.
    GetPbftSyncPacket,
    /// PBFT synchronization response payload.
    PbftSyncPacket,
    /// Request for DAG synchronization data.
    GetDagSyncPacket,
    /// Pillar vote propagation payload.
    PillarVotePacket,
    /// Request for a bundle of pillar votes.
    GetPillarVotesBundlePacket,
    /// Bundle of pillar votes sent during synchronization.
    PillarVotesBundlePacket,
    /// Bundle of PBFT blocks sent during synchronization.
    PbftBlocksBundlePacket,

    /// Number of known packet type values below [`PacketType::Unknown`].
    PacketCount,

    /// Unknown or unsupported packet type marker.
    Unknown = 254,
}

impl PacketType {
    /// Returns whether the packet is relevant while the native owner is in deep PBFT sync.
    pub fn allowed_during_deep_sync(self) -> bool {
        matches!(
            self,
            Self::StatusPacket | Self::GetPbftSyncPacket | Self::PbftSyncPacket
        )
    }

    pub(crate) fn is_priority_marker(self) -> bool {
        matches!(
            self,
            Self::HighPriorityPackets | Self::MidPriorityPackets | Self::LowPriorityPackets
        )
    }
}

/// DAG fields required by scheduler dependencies. This does not validate the block.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DagPacketOrder {
    /// Lower-level work prevents higher-level DAG work from starting.
    pub level: u64,
    /// Identifies duplicate DAG blocks while one of them is in flight.
    pub signature: [u8; 65],
}

/// Reads only the scheduling fields of the v5/v6 DAG-block packet.
///
/// The packet wraps a transaction list and an eight-field signed DAG block.
/// Incomplete scheduling fields return `None`. The admission owner still
/// receives the original packet and decides whether it is malformed.
pub fn dag_packet_order(bytes: &[u8]) -> Option<DagPacketOrder> {
    let packet = Rlp::new(bytes);
    let (block, offset) = packet.at_with_offset(1).ok()?;
    if offset.checked_add(block.as_raw().len())? != bytes.len() {
        return None;
    }
    Some(DagPacketOrder {
        level: block.val_at(1).ok()?,
        signature: block.at(6).ok()?.data().ok()?.try_into().ok()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rlp::RlpStream;

    #[test]
    fn reads_dag_order_without_decoding_other_fields() {
        let signature = [0x81; 65];
        let mut packet = RlpStream::new_list(2);
        packet.begin_list(0);
        packet.begin_list(8);
        packet.append_empty_data().append(&7_u64);
        for _ in 0..4 {
            packet.append_empty_data();
        }
        packet.append(&signature.as_slice()).append_empty_data();
        let encoded = packet.out();
        assert_eq!(
            dag_packet_order(&encoded),
            Some(DagPacketOrder {
                level: 7,
                signature
            })
        );
        let inputs = Rlp::new(&encoded);
        let mut too_many_fields = RlpStream::new_list(3);
        too_many_fields.append_raw(inputs.at(0).unwrap().as_raw(), 1);
        too_many_fields.append_raw(inputs.at(1).unwrap().as_raw(), 1);
        too_many_fields.append_empty_data();
        assert_eq!(dag_packet_order(&too_many_fields.out()), None);
        assert_eq!(dag_packet_order(&[0xc0]), None);
    }
}
