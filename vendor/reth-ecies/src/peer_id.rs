// Adapted from crates/net/peers/src/lib.rs in Reth v1.8.3.

use alloy_primitives::B512 as PeerId;
use secp256k1::{PublicKey, constants::UNCOMPRESSED_PUBLIC_KEY_SIZE};

const UNCOMPRESSED_PUBLIC_KEY_TAG: u8 = 4;

pub(crate) fn pk2id(key: &PublicKey) -> PeerId {
    PeerId::from_slice(&key.serialize_uncompressed()[1..])
}

pub(crate) fn id2pk(id: PeerId) -> Result<PublicKey, secp256k1::Error> {
    let mut key = [0u8; UNCOMPRESSED_PUBLIC_KEY_SIZE];
    key[0] = UNCOMPRESSED_PUBLIC_KEY_TAG;
    key[1..].copy_from_slice(id.as_slice());
    PublicKey::from_slice(&key)
}
