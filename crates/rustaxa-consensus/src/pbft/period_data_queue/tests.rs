//! Signed block and vote fixtures for period queue and sync packet tests.

mod period_payload;
mod queue;
mod sync_packets;

use super::*;
use k256::ecdsa::signature::hazmat::PrehashSigner;

use crate::pbft_vote_validation::legacy_pbft_vote_signing_hash;

use k256::ecdsa::SigningKey;

use rlp::RlpStream;

use tiny_keccak::{Hasher, Keccak};

fn decode_encoded_period_data_queue_push(
    request: EncodedPeriodDataQueuePushRequest,
) -> Result<PeriodDataQueuePushRequest> {
    Ok(super::decode_encoded_period_data_queue_push(request)?.with_chain_size(0))
}

fn keccak256(bytes: &[u8]) -> H256 {
    let mut hasher = Keccak::v256();
    let mut output = [0u8; 32];
    hasher.update(bytes);
    hasher.finalize(&mut output);
    output.into()
}

fn append_unsigned_pbft_fields(stream: &mut RlpStream, period: u64, order_hash: &[u8]) {
    stream.append(&H256::repeat_byte(0x11));
    stream.append(&H256::repeat_byte(0x22));
    stream.append(&order_hash);
    stream.append(&H256::repeat_byte(0x44));
    stream.append(&period);
    stream.append(&7u64);
    stream.begin_list(0);
}

fn signed_pbft_block(
    period: u64,
    extra_data: Option<&[u8]>,
    order_hash: &[u8],
    recovery_id_override: Option<u8>,
) -> Vec<u8> {
    let unsigned_fields = if extra_data.is_some() { 8 } else { 7 };
    let mut unsigned = RlpStream::new_list(unsigned_fields);
    append_unsigned_pbft_fields(&mut unsigned, period, order_hash);
    if let Some(extra_data) = extra_data {
        unsigned.append(&extra_data);
    }
    let signing_key = SigningKey::from_slice(&[0x42; 32]).unwrap();
    let (signature, recovery_id) = signing_key
        .sign_prehash(keccak256(&unsigned.out()).as_bytes())
        .unwrap();
    let mut signature_bytes = signature.to_bytes().to_vec();
    signature_bytes.push(recovery_id_override.unwrap_or_else(|| recovery_id.to_byte()));

    let mut block = RlpStream::new_list(unsigned_fields + 1);
    append_unsigned_pbft_fields(&mut block, period, order_hash);
    if let Some(extra_data) = extra_data {
        block.append(&extra_data);
    }
    block.append(&signature_bytes);
    block.out().to_vec()
}

fn encoded_period_data_with(
    period: u64,
    previous_cert_bundle: Option<&[u8]>,
    extra_data: Option<&[u8]>,
) -> Vec<u8> {
    let block = signed_pbft_block(period, extra_data, &[0x33; 32], None);
    encoded_period_data_from_block(&block, previous_cert_bundle, None)
}

fn encoded_period_data_from_block(
    block: &[u8],
    previous_cert_bundle: Option<&[u8]>,
    dag_bundle: Option<&[u8]>,
) -> Vec<u8> {
    let mut period_data = RlpStream::new_list(4);
    period_data.append_raw(block, 1);
    if let Some(previous_cert_bundle) = previous_cert_bundle {
        period_data.append_raw(previous_cert_bundle, 1);
    } else {
        period_data.append_empty_data();
    }
    if let Some(dag_bundle) = dag_bundle {
        period_data.append_raw(dag_bundle, 1);
    } else {
        period_data.append_empty_data();
    }
    period_data.begin_list(0);
    period_data.out().to_vec()
}

fn encoded_period_data(period: u64) -> Vec<u8> {
    encoded_period_data_with(period, None, None)
}

fn pbft_sync_packet(period_data: &[u8], current_cert_bundle: Option<&[u8]>) -> Vec<u8> {
    let mut packet = RlpStream::new_list(3);
    packet.append(&true);
    packet.append_raw(period_data, 1);
    if let Some(bundle) = current_cert_bundle {
        packet.append_raw(bundle, 1);
    } else {
        packet.append(&0u8);
    }
    packet.out().to_vec()
}

fn signed_cert_bundle() -> (Vec<u8>, Vec<u8>) {
    signed_cert_bundle_for(1, H256::repeat_byte(0x77))
}

fn signed_cert_bundle_for(period: u64, block_hash: H256) -> (Vec<u8>, Vec<u8>) {
    let round = 0u64;
    let step = 3u64;
    let proof = vec![0x61; 80];
    let mut sortition = RlpStream::new_list(4);
    sortition.append(&period);
    sortition.append(&round);
    sortition.append(&step);
    sortition.append(&proof);
    let sortition_bytes = sortition.out().to_vec();
    let signing_key = SigningKey::from_slice(&[0x24; 32]).unwrap();
    let (signature, recovery_id) = signing_key
        .sign_prehash(legacy_pbft_vote_signing_hash(block_hash, &sortition_bytes).as_bytes())
        .unwrap();
    let mut signature_bytes = signature.to_bytes().to_vec();
    signature_bytes.push(recovery_id.to_byte());

    let mut canonical = RlpStream::new_list(3);
    canonical.append(&block_hash);
    canonical.append(&sortition_bytes);
    canonical.append(&signature_bytes);
    let canonical = canonical.out().to_vec();

    let mut optimized = RlpStream::new_list(2);
    optimized.append(&proof);
    optimized.append(&signature_bytes);
    let optimized = optimized.out().to_vec();
    let mut bundle = RlpStream::new_list(5);
    bundle.append(&block_hash);
    bundle.append(&period);
    bundle.append(&round);
    bundle.append(&step);
    bundle.begin_list(1);
    bundle.append_raw(&optimized, 1);
    (bundle.out().to_vec(), canonical)
}
