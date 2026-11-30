//! Hashing and address recovery shared by the protocol codecs.

use ethereum_types::{H160, H256};
use k256::ecdsa::{RecoveryId, Signature, VerifyingKey};
use tiny_keccak::{Hasher, Keccak};

/// Returns the Keccak-256 digest of the supplied bytes.
///
/// Accepts any byte slice, including an empty slice. Callers prepare the
/// required signing or storage representation before they hash it.
pub fn keccak256(bytes: &[u8]) -> H256 {
    let mut digest = [0; 32];
    let mut hasher = Keccak::v256();
    hasher.update(bytes);
    hasher.finalize(&mut digest);
    H256(digest)
}

/// Recovers the address from a secp256k1 signature over a protocol digest.
///
/// The signature consists of 32-byte `r` and `s` values and a recovery ID
/// from 0 through 3. Returns `None` for high-s signatures, invalid scalars,
/// invalid recovery IDs, or failed public key recovery.
pub fn recover_address(signature: &[u8; 65], digest: &H256) -> Option<H160> {
    let recovery_id = RecoveryId::try_from(signature[64]).ok()?;
    let signature = Signature::try_from(&signature[..64]).ok()?;
    let public_key =
        VerifyingKey::recover_from_prehash(digest.as_bytes(), &signature, recovery_id).ok()?;
    let uncompressed = public_key.to_encoded_point(false);
    let public_key_hash = keccak256(&uncompressed.as_bytes()[1..]);
    Some(H160::from_slice(&public_key_hash.as_bytes()[12..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keccak256_matches_empty_and_nonempty_vectors() {
        for (input, expected) in [
            (
                b"".as_slice(),
                "c5d2460186f7233c927e7db2dcc703c0e500b653ca82273b7bfad8045d85a470",
            ),
            (
                b"abc".as_slice(),
                "4e03657aea45a94fc7d47ba826c8d667c0d1e6e33a64a036ec44f58fa12d6c45",
            ),
        ] {
            assert_eq!(keccak256(input), expected.parse::<H256>().unwrap());
        }
    }
}
