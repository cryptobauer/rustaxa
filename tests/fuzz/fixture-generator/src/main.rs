//! Write signed and malformed PBFT fixtures without calling the decoder under test.

use ethereum_types::{H160, H256};
use k256::ecdsa::SigningKey;
use k256::ecdsa::signature::hazmat::PrehashSigner;
use rlp::{Rlp, RlpStream};
use std::{env, fs, path::PathBuf};
use tiny_keccak::{Hasher, Keccak};

fn keccak256(bytes: &[u8]) -> H256 {
    let mut state = Keccak::v256();
    state.update(bytes);
    let mut hash = [0; 32];
    state.finalize(&mut hash);
    H256::from(hash)
}

fn append_pbft_fields_without_extra(stream: &mut RlpStream, period: u64, timestamp: u64) {
    stream.append(&ethereum_types::H256::from_low_u64_be(10));
    stream.append(&ethereum_types::H256::from_low_u64_be(11));
    stream.append(&ethereum_types::H256::from_low_u64_be(12));
    stream.append(&ethereum_types::H256::from_low_u64_be(13));
    stream.append(&period);
    stream.append(&timestamp);
    stream.begin_list(0);
}

fn signed_pbft_block_without_extra(
    signing_key: &SigningKey,
    period: u64,
    timestamp: u64,
) -> Vec<u8> {
    let mut unsigned_stream = RlpStream::new_list(7);
    append_pbft_fields_without_extra(&mut unsigned_stream, period, timestamp);
    let message_hash = keccak256(&unsigned_stream.out());
    let (signature, recovery_id) = signing_key.sign_prehash(message_hash.as_bytes()).unwrap();
    let mut signature_bytes = signature.to_bytes().to_vec();
    signature_bytes.push(recovery_id.to_byte());

    let mut signed_stream = RlpStream::new_list(8);
    append_pbft_fields_without_extra(&mut signed_stream, period, timestamp);
    signed_stream.append(&signature_bytes);
    signed_stream.out().to_vec()
}

fn invalid_signed_pbft_block() -> Vec<u8> {
    let mut stream = RlpStream::new_list(8);
    append_pbft_fields_without_extra(&mut stream, 7, 11);
    stream.append(&vec![0u8; 64]);
    stream.out().to_vec()
}

fn append_pbft_block_fields(
    stream: &mut RlpStream,
    period: u64,
    timestamp: u64,
    extra_data: &[u8],
) {
    stream.append(&H256::from_low_u64_be(10));
    stream.append(&H256::from_low_u64_be(11));
    stream.append(&H256::from_low_u64_be(12));
    stream.append(&H256::from_low_u64_be(13));
    stream.append(&period);
    stream.append(&timestamp);
    stream.begin_list(0);
    stream.append(&extra_data);
}

fn signed_pbft_block_rlp(
    signing_key: &SigningKey,
    period: u64,
    timestamp: u64,
    extra_data: &[u8],
) -> Vec<u8> {
    let mut unsigned_stream = RlpStream::new_list(8);
    append_pbft_block_fields(&mut unsigned_stream, period, timestamp, extra_data);
    let msg = keccak256(&unsigned_stream.out());
    let (signature, recovery_id) = signing_key.sign_prehash(msg.as_bytes()).unwrap();
    let mut signature_bytes = signature.to_bytes().to_vec();
    signature_bytes.push(recovery_id.to_byte());

    let mut signed_stream = RlpStream::new_list(9);
    append_pbft_block_fields(&mut signed_stream, period, timestamp, extra_data);
    signed_stream.append(&signature_bytes);
    signed_stream.out().to_vec()
}

fn address_from_signing_key(signing_key: &SigningKey) -> H160 {
    let public_key = signing_key.verifying_key().to_sec1_point(false);
    let public_key_hash = keccak256(&public_key.as_bytes()[1..]);
    H160::from_slice(&public_key_hash.as_bytes()[12..])
}

fn main() {
    let dir = PathBuf::from(env::args_os().nth(1).unwrap());
    let eight_key = SigningKey::from_slice(&[9; 32]).unwrap();
    let nine_key = SigningKey::from_slice(&[7; 32]).unwrap();
    let eight = signed_pbft_block_without_extra(&eight_key, 7, 11);
    let nine = signed_pbft_block_rlp(&nine_key, 42, 12345, &[0xc2, 1, 2]);
    let mut extended = RlpStream::new_list(10);
    for field in Rlp::new(&eight).iter() {
        extended.append_raw(field.as_raw(), 1);
    }
    extended.append_empty_data();
    extended.append_empty_data();
    let mut trailing = eight.clone();
    trailing.push(0x80);
    for (name, bytes) in [
        ("signed-eight.rlp", eight),
        ("signed-nine-extra.rlp", nine),
        ("ten-fields.rlp", extended.out().to_vec()),
        ("trailing-byte.rlp", trailing),
        ("short-signature.rlp", invalid_signed_pbft_block()),
    ] {
        println!("{name} bytes={} hash={:#x}", bytes.len(), keccak256(&bytes));
        fs::write(dir.join(name), bytes).unwrap();
    }
    println!("eight author={:#x}", address_from_signing_key(&eight_key));
    println!("nine author={:#x}", address_from_signing_key(&nine_key));
}
