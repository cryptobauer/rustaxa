//! Shares signer fixtures across vote inspection and sortition tests.

use super::*;
use k256::ecdsa::SigningKey;

use crate::test_keys::VRF_SECRET as VRF_SECRET_KEY;

mod canonical;
mod planning;
mod sortition;

fn signer_address(signing_key: &SigningKey) -> H160 {
    let public_key = signing_key.verifying_key().to_sec1_point(false);
    let public_key_hash = keccak256(&public_key.as_bytes()[1..]);
    H160::from_slice(&public_key_hash.as_bytes()[12..])
}
