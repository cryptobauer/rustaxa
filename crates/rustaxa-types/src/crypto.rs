//! Hashing and address recovery shared by the protocol codecs.

use ethereum_types::{H160, H256};
use secp256k1::ecdsa::{RecoverableSignature, RecoveryId};
use secp256k1::{Message, SECP256K1};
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
/// from 0 through 3. Returns `None` for invalid scalars, invalid recovery IDs,
/// or failed public key recovery.
pub fn recover_address(signature: &[u8; 65], digest: &H256) -> Option<H160> {
    recover_public_key(signature, digest).map(|key| address_from_public_key(&key))
}

/// Recovers the uncompressed secp256k1 key without its SEC1 prefix.
///
/// Uses the same signature format and rejection rules as [`recover_address`].
pub fn recover_public_key(signature: &[u8; 65], digest: &H256) -> Option<[u8; 64]> {
    let recovery_id = RecoveryId::try_from(i32::from(signature[64])).ok()?;
    let signature = RecoverableSignature::from_compact(&signature[..64], recovery_id).ok()?;
    let message = Message::from_digest(digest.0);
    let public_key = SECP256K1.recover_ecdsa(&message, &signature).ok()?;
    let [_, coordinates @ ..] = public_key.serialize_uncompressed();
    Some(coordinates)
}

/// Derives the Ethereum address from the 64 coordinate bytes of an uncompressed key.
pub fn address_from_public_key(public_key: &[u8; 64]) -> H160 {
    let hash = keccak256(public_key);
    H160::from_slice(&hash.as_bytes()[12..])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check_recovery(r: H256, s: H256, digest: H256, recovery: u8, expected: Option<[u8; 64]>) {
        use k256::ecdsa::{RecoveryId, Signature, VerifyingKey};

        let mut bytes = [0; 65];
        bytes[..32].copy_from_slice(r.as_bytes());
        bytes[32..64].copy_from_slice(s.as_bytes());
        bytes[64] = recovery;
        let legacy = (|| {
            let recovery = RecoveryId::try_from(recovery).ok()?;
            let signature = Signature::try_from(&bytes[..64]).ok()?;
            let key =
                VerifyingKey::recover_from_prehash(digest.as_bytes(), &signature, recovery).ok()?;
            key.to_sec1_point(false).as_bytes()[1..].try_into().ok()
        })();
        assert_eq!(legacy, expected);
        assert_eq!(recover_public_key(&bytes, &digest), expected);
    }

    fn key_coordinates(x: &str, y: &str) -> [u8; 64] {
        let mut bytes = [0; 64];
        bytes[..32].copy_from_slice(x.parse::<H256>().unwrap().as_bytes());
        bytes[32..].copy_from_slice(y.parse::<H256>().unwrap().as_bytes());
        bytes
    }

    #[test]
    fn recovery_matches_independent_curve_vectors_and_previous_backend() {
        // For equations with r = 2, both x = r and x = r + n lift to the curve.
        // Compute each Q = r^-1 (sR - zG) with independent affine field arithmetic.
        let vectors = [
            (
                "18968ff050be2ddcdb373fae77ed72758d21cb492dfc18761d686088f217192c",
                "8730b11e66fbaf36392022c4634eb46af7a501495be539282a501c9f332f0a2c",
            ),
            (
                "550d187ccbc9ddbb15a35e3d932fa811a4815b52a00fbe8a91d408a4ae7100a3",
                "ba87ac0300b995a4e0d1c2f470f6d9f568d33497fd12cf486884e8e1613f7ab6",
            ),
            (
                "a9c574b26f770c4ad3d8b16f292ce3238973f00029a11b493f617b2f98376edc",
                "9554818e7c909485be12f57ab8e1df1979690401c1f1f382c094ddc1f7fcb8ef",
            ),
            (
                "13d5ee85f162080e251031d4beaac7118253399194c5071ab9722ddd0b0e342f",
                "6442e1bdf60ce559d322bac6e04d4b29269d57c6cb491189e7e0605d337ff7e8",
            ),
        ];
        let r = H256::from_low_u64_be(2);
        let s = H256::from_low_u64_be(1);
        let digest = H256::from_low_u64_be(2);
        let high_s = "fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364140"
            .parse::<H256>()
            .unwrap();
        for (id, (x, y)) in (0_u8..).zip(vectors) {
            let expected = Some(key_coordinates(x, y));
            check_recovery(r, s, digest, id, expected);
            check_recovery(r, high_s, digest, id ^ 1, expected);
        }
        check_recovery(
            r,
            s,
            H256::from_low_u64_be(3),
            0,
            Some(key_coordinates(
                "5e69906a60ae3aa1d24ddc89d11d519adf794b92db1ad435b7aa6cba4bad645f",
                "c91f06fb5bb7cd24250f8e9392859ae698dc29c2b63c35d8b36b36a87270bb6c",
            )),
        );

        let generator_x = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798"
            .parse::<H256>()
            .unwrap();
        check_recovery(generator_x, s, s, 0, None);
        check_recovery(generator_x, s, digest, 2, None);
        check_recovery(H256::from_low_u64_be(5), s, digest, 0, None);
        check_recovery(H256::zero(), s, digest, 0, None);
        check_recovery(r, H256::zero(), digest, 0, None);
        check_recovery(H256::repeat_byte(0xff), s, digest, 0, None);
        check_recovery(r, H256::repeat_byte(0xff), digest, 0, None);
        for id in 4..=u8::MAX {
            check_recovery(r, s, digest, id, None);
        }
    }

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
