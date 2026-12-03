//! Encodes and decodes the DAG packet wire formats.

use super::*;

type DecodedDagSyncPacket = (u64, u64, Vec<Vec<u8>>, Vec<Vec<u8>>);

pub(in crate::network::service) fn decode_get_dag_sync_request(
    packet_rlp: &[u8],
) -> Option<(u64, Vec<H256>)> {
    let packet = Rlp::new(packet_rlp);
    if packet.item_count().ok()? != 2 {
        return None;
    }
    let request_period = packet.val_at(0).ok()?;
    let hashes = packet.at(1).ok()?;
    if !hashes.is_list() {
        return None;
    }
    let mut unique = HashSet::new();
    let mut ordered = Vec::new();
    for index in 0..hashes.item_count().ok()? {
        let hash = hashes.val_at::<H256>(index).ok()?;
        if unique.insert(hash) {
            ordered.push(hash);
        }
    }
    Some((request_period, ordered))
}

pub(super) fn encode_dag_sync_packet(
    request_period: u64,
    payload: &DagRuntimeNonFinalizedSyncPayload,
) -> Vec<u8> {
    let mut packet = RlpStream::new_list(4);
    packet.append(&request_period);
    packet.append(&payload.period);
    packet.begin_list(payload.storage.transactions.len());
    for transaction in &payload.storage.transactions {
        packet.append_raw(&transaction.tx_rlp, 1);
    }
    packet.begin_list(payload.storage.blocks.len());
    for block in &payload.storage.blocks {
        packet.append_raw(&block.block_rlp, 1);
    }
    packet.out().to_vec()
}

fn decode_rlp_list_raw(value: &Rlp<'_>) -> Option<Vec<Vec<u8>>> {
    if !value.is_list() {
        return None;
    }
    (0..value.item_count().ok()?)
        .map(|index| value.at(index).ok().map(|item| item.as_raw().to_vec()))
        .collect()
}

pub(in crate::network::service) fn decode_dag_block_packet(
    packet_rlp: &[u8],
) -> Option<(Vec<Vec<u8>>, Vec<u8>)> {
    let packet = Rlp::new(packet_rlp);
    if packet.item_count().ok()? != 2 {
        return None;
    }
    let transactions = decode_rlp_list_raw(&packet.at(0).ok()?)?;
    let block = packet.at(1).ok()?.as_raw().to_vec();
    Some((transactions, block))
}

pub(super) fn decode_dag_sync_packet(packet_rlp: &[u8]) -> Option<DecodedDagSyncPacket> {
    let packet = Rlp::new(packet_rlp);
    if packet.item_count().ok()? != 4 {
        return None;
    }
    Some((
        packet.val_at(0).ok()?,
        packet.val_at(1).ok()?,
        decode_rlp_list_raw(&packet.at(2).ok()?)?,
        decode_rlp_list_raw(&packet.at(3).ok()?)?,
    ))
}
