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
    Ok(draft03::is_valid_key(public_key_array(public_key)?))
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
        public_key_array(public_key)?,
        proof_array(proof)?,
        message,
    ))
}

/// Hashes the gamma point of an 80-byte proof without verifying its challenge.
/// Returns an error if the proof has the wrong length or the gamma point is invalid.
pub fn proof_to_hash(proof: &[u8]) -> Result<[u8; VRF_OUTPUT_BYTES]> {
    draft03::proof_to_hash(proof_array(proof)?).context("VRF proof-to-hash conversion failed")
}

/// Computes the legacy little-endian VRF threshold. Counts of zero or one
/// use the first 16 bits of the output.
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

    let mut candidate = u16::from_le_bytes([output[0], output[1]]);
    let mut minimum = candidate;
    for _ in 1..vote_count {
        candidate = candidate.wrapping_mul(MINSTD_RAND_MULTIPLIER);
        minimum = minimum.min(candidate);
    }
    minimum
}

fn public_key_array(public_key: &[u8]) -> Result<&[u8; VRF_PUBLIC_KEY_BYTES]> {
    public_key
        .try_into()
        .map_err(|_| anyhow::anyhow!("VRF public key must be {VRF_PUBLIC_KEY_BYTES} bytes"))
}

fn secret_key_array(secret_key: &[u8]) -> Result<&[u8; VRF_SECRET_KEY_BYTES]> {
    secret_key
        .try_into()
        .map_err(|_| anyhow::anyhow!("VRF secret key must be {VRF_SECRET_KEY_BYTES} bytes"))
}

pub(crate) fn proof_array(proof: &[u8]) -> Result<&[u8; VRF_PROOF_BYTES]> {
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

        assert_eq!(threshold_from_output(&output, 0), 0x1234);
        assert_eq!(threshold_from_output(&output, 1), 0x1234);
        assert_eq!(threshold_from_output(&output, 3), 0x1234);
        assert_eq!(threshold_from_output(&output, 6), 0x080c);
    }
}
