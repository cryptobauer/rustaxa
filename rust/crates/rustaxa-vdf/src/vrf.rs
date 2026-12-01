//! Taraxa draft-03 VRF operations and the legacy sortition threshold.
//! The public functions check the byte lengths before decoding keys and proofs.

mod draft03;

use anyhow::{Context, Result, bail, ensure};
use zeroize::Zeroizing;

/// Size in bytes of a Taraxa VRF public key.
pub const VRF_PUBLIC_KEY_BYTES: usize = 32;
/// Size in bytes of a Taraxa VRF secret key.
pub const VRF_SECRET_KEY_BYTES: usize = 64;
/// Size in bytes of a Taraxa VRF proof.
pub const VRF_PROOF_BYTES: usize = 80;
/// Size in bytes of a Taraxa VRF output.
pub const VRF_OUTPUT_BYTES: usize = 64;

/// Retained for callers that initialize the VRF. The Rust backend is ready on entry.
pub fn initialize_vrf() -> Result<()> {
    Ok(())
}

/// Returns the stored public half of a 64-byte Taraxa secret key.
/// Use `validated_public_key_from_secret` to check it against the seed.
pub fn public_key_from_secret(secret_key: &[u8]) -> Result<[u8; VRF_PUBLIC_KEY_BYTES]> {
    let secret_key = secret_key_array(secret_key)?;
    Ok(*secret_key.last_chunk().unwrap())
}

/// Derives the public key and a zeroizing 64-byte secret key from the seed.
pub fn keypair_from_seed(
    seed: &[u8; 32],
) -> Result<(
    [u8; VRF_PUBLIC_KEY_BYTES],
    Zeroizing<[u8; VRF_SECRET_KEY_BYTES]>,
)> {
    let secret = draft03::wallet(seed);
    Ok((*secret.last_chunk().unwrap(), secret))
}

/// Returns the public key derived from the seed in a 64-byte Taraxa secret key.
/// Rejects an invalid length or a stored public key that
/// differs from the derived key. Clears the temporary secret on return.
pub fn validated_public_key_from_secret(secret_key: &[u8]) -> Result<[u8; VRF_PUBLIC_KEY_BYTES]> {
    let secret_key = secret_key_array(secret_key)?;
    let (public, _secret) = keypair_from_seed(secret_key.first_chunk::<32>().unwrap())?;
    ensure!(
        public == secret_key[VRF_SECRET_KEY_BYTES - VRF_PUBLIC_KEY_BYTES..],
        "VRF_WALLET_SEED_MISMATCH"
    );
    Ok(public)
}

/// Returns whether a 32-byte encoded public key passes Taraxa's point and order checks.
pub fn is_valid_public_key(public_key: &[u8]) -> Result<bool> {
    Ok(draft03::is_valid_key(&public_key_array(public_key)?))
}

/// Creates a proof from a 64-byte secret key and the exact message bytes.
/// Returns an error if the stored public point cannot be decoded or mapped.
pub fn prove(secret_key: &[u8], message: &[u8]) -> Result<[u8; VRF_PROOF_BYTES]> {
    draft03::prove(secret_key_array(secret_key)?, message).context("VRF proof creation failed")
}

/// Checks the public key, proof, and message and returns the 64-byte output.
/// Returns `None` for invalid proof data and an error for an incorrect input length.
pub fn verify_output(
    public_key: &[u8],
    proof: &[u8],
    message: &[u8],
) -> Result<Option<[u8; VRF_OUTPUT_BYTES]>> {
    Ok(draft03::verify(
        &public_key_array(public_key)?,
        &proof_array(proof)?,
        message,
    ))
}

/// Hashes the gamma point of an 80-byte proof without verifying its challenge.
/// Returns an error if the proof has the wrong length or the gamma point is invalid.
pub fn proof_to_hash(proof: &[u8]) -> Result<[u8; VRF_OUTPUT_BYTES]> {
    draft03::proof_to_hash(&proof_array(proof)?).context("VRF proof-to-hash conversion failed")
}

/// Computes the legacy little-endian VRF threshold for one or more votes.
///
/// Inputs:
/// - `output`: verified or compatibility-derived VRF output bytes.
/// - `vote_count`: normalized vote count as accepted by C++
///   `VrfSortitionBase::thresholdFromOutput`.
///
/// Output:
/// - minimum 16-bit threshold over the minstd-derived sequence.
pub fn threshold_from_output(output: &[u8; VRF_OUTPUT_BYTES], vote_count: u16) -> u16 {
    const MINSTD_RAND_MULTIPLIER: u16 = 48271;

    let mut threshold = (u16::from(output[1]) << 8) | u16::from(output[0]);
    if vote_count > 1 {
        let mut min_threshold = threshold;
        let mut threshold_candidate = threshold;
        for _ in 1..vote_count {
            threshold_candidate = threshold_candidate.wrapping_mul(MINSTD_RAND_MULTIPLIER);
            if threshold_candidate < min_threshold {
                min_threshold = threshold_candidate;
            }
        }
        threshold = min_threshold;
    }
    threshold
}

pub(crate) fn public_key_array(public_key: &[u8]) -> Result<[u8; VRF_PUBLIC_KEY_BYTES]> {
    public_key
        .try_into()
        .map_err(|_| anyhow::anyhow!("VRF public key must be {VRF_PUBLIC_KEY_BYTES} bytes"))
}

fn secret_key_array(secret_key: &[u8]) -> Result<&[u8; VRF_SECRET_KEY_BYTES]> {
    secret_key
        .try_into()
        .map_err(|_| anyhow::anyhow!("VRF secret key must be {VRF_SECRET_KEY_BYTES} bytes"))
}

pub(crate) fn proof_array(proof: &[u8]) -> Result<[u8; VRF_PROOF_BYTES]> {
    proof
        .try_into()
        .map_err(|_| anyhow::anyhow!("VRF proof must be {VRF_PROOF_BYTES} bytes"))
}

pub(crate) fn normalized_vote_count(vote_count: u64, total_vote_count: u64) -> Result<u16> {
    const VOTES_PROPORTION: u64 = 1000;

    if total_vote_count == 0 {
        bail!("VRF total vote count cannot be zero");
    }
    Ok((vote_count.wrapping_mul(VOTES_PROPORTION) / total_vote_count) as u16)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET_KEY: [u8; VRF_SECRET_KEY_BYTES] = [
        0x90, 0xf5, 0x9a, 0x7e, 0xe7, 0xa3, 0x92, 0xc8, 0x11, 0xc5, 0xd2, 0x99, 0xb5, 0x57, 0xa4,
        0xe0, 0x9e, 0x61, 0x0d, 0xe7, 0xd1, 0x09, 0xd6, 0xb3, 0xfc, 0xb1, 0x9a, 0xb8, 0xd5, 0x1c,
        0x9a, 0x0d, 0x93, 0x1f, 0x5e, 0x7d, 0xb0, 0x7c, 0x99, 0x69, 0xe4, 0x38, 0xdb, 0x7e, 0x28,
        0x7e, 0xab, 0xba, 0xac, 0xa4, 0x9c, 0xa4, 0x14, 0xf5, 0xf3, 0xa4, 0x02, 0xea, 0x69, 0x97,
        0xad, 0xe4, 0x00, 0x81,
    ];

    #[test]
    fn vrf_roundtrip_verifies_and_derives_output() {
        let message = b"rustaxa-vrf";
        let public_key = public_key_from_secret(&SECRET_KEY).unwrap();
        assert!(is_valid_public_key(&public_key).unwrap());

        let proof = prove(&SECRET_KEY, message).unwrap();
        let strict_output = verify_output(&public_key, &proof, message)
            .unwrap()
            .unwrap();
        let compatibility_output = proof_to_hash(&proof).unwrap();

        assert_eq!(strict_output, compatibility_output);
        assert!(
            verify_output(&public_key, &proof, b"other")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn vrf_proof_matches_taraxa_vector() {
        // Second vector in submodules/taraxa-vrf/test/default/vrf.c.
        const SEED: [u8; 32] = [
            0x4c, 0xcd, 0x08, 0x9b, 0x28, 0xff, 0x96, 0xda, 0x9d, 0xb6, 0xc3, 0x46, 0xec, 0x11,
            0x4e, 0x0f, 0x5b, 0x8a, 0x31, 0x9f, 0x35, 0xab, 0xa6, 0x24, 0xda, 0x8c, 0xf6, 0xed,
            0x4f, 0xb8, 0xa6, 0xfb,
        ];
        const PUBLIC_KEY: [u8; VRF_PUBLIC_KEY_BYTES] = [
            0x3d, 0x40, 0x17, 0xc3, 0xe8, 0x43, 0x89, 0x5a, 0x92, 0xb7, 0x0a, 0xa7, 0x4d, 0x1b,
            0x7e, 0xbc, 0x9c, 0x98, 0x2c, 0xcf, 0x2e, 0xc4, 0x96, 0x8c, 0xc0, 0xcd, 0x55, 0xf1,
            0x2a, 0xf4, 0x66, 0x0c,
        ];
        const PROOF: [u8; VRF_PROOF_BYTES] = [
            0xae, 0x5b, 0x66, 0xbd, 0xf0, 0x4b, 0x4c, 0x01, 0x0b, 0xfe, 0x32, 0xb2, 0xfc, 0x12,
            0x6e, 0xad, 0x21, 0x07, 0xb6, 0x97, 0x63, 0x4f, 0x6f, 0x73, 0x37, 0xb9, 0xbf, 0xf8,
            0x78, 0x5e, 0xe1, 0x11, 0x20, 0x00, 0x95, 0xec, 0xe8, 0x7d, 0xde, 0x4d, 0xbe, 0x87,
            0x34, 0x3f, 0x6d, 0xf3, 0xb1, 0x07, 0xd9, 0x17, 0x98, 0xc8, 0xa7, 0xeb, 0x12, 0x45,
            0xd3, 0xbb, 0x9c, 0x5a, 0xaf, 0xb0, 0x93, 0x35, 0x8c, 0x13, 0xe6, 0xae, 0x11, 0x11,
            0xa5, 0x57, 0x17, 0xe8, 0x95, 0xfd, 0x15, 0xf9, 0x9f, 0x07,
        ];
        const OUTPUT: [u8; VRF_OUTPUT_BYTES] = [
            0x94, 0xf4, 0x48, 0x7e, 0x1b, 0x2f, 0xec, 0x95, 0x43, 0x09, 0xef, 0x12, 0x89, 0xec,
            0xb2, 0xe1, 0x50, 0x43, 0xa2, 0x46, 0x1e, 0xcc, 0x7b, 0x2a, 0xe7, 0xd4, 0x47, 0x06,
            0x07, 0xef, 0x82, 0xeb, 0x1c, 0xfa, 0x97, 0xd8, 0x49, 0x91, 0xfe, 0x4a, 0x7b, 0xfd,
            0xfd, 0x71, 0x56, 0x06, 0xbc, 0x27, 0xe2, 0x96, 0x7a, 0x6c, 0x55, 0x7c, 0xfb, 0x58,
            0x75, 0x87, 0x9b, 0x67, 0x17, 0x40, 0xb7, 0xd8,
        ];
        let message = b"\x72";
        let (public, secret) = keypair_from_seed(&SEED).unwrap();

        assert_eq!(public, PUBLIC_KEY);
        assert_eq!(prove(secret.as_slice(), message).unwrap(), PROOF);
        assert_eq!(
            verify_output(&public, &PROOF, message).unwrap(),
            Some(OUTPUT)
        );
        assert_eq!(proof_to_hash(&PROOF).unwrap(), OUTPUT);
    }

    #[test]
    fn seed_derivation_matches_the_existing_taraxa_pair() {
        let (public, secret) = keypair_from_seed(SECRET_KEY.first_chunk().unwrap()).unwrap();
        assert!(secret.as_slice() == SECRET_KEY);
        assert_eq!(public, public_key_from_secret(&SECRET_KEY).unwrap());
    }

    #[test]
    fn threshold_uses_legacy_little_endian_minstd_sequence() {
        let mut output = [0_u8; VRF_OUTPUT_BYTES];
        output[0] = 0x34;
        output[1] = 0x12;

        assert_eq!(threshold_from_output(&output, 1), 0x1234);
        assert_eq!(
            threshold_from_output(&output, 3),
            [
                0x1234_u16,
                0x1234_u16.wrapping_mul(48271),
                0x1234_u16.wrapping_mul(48271).wrapping_mul(48271)
            ]
            .into_iter()
            .min()
            .unwrap()
        );
    }
}
