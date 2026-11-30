//! Taraxa VRF compatibility wrapper over the vendored libsodium VRF ABI.
//!
//! This module centralizes all unsafe calls to the C VRF implementation and
//! exposes shape-checked Rust functions for key derivation, proof generation,
//! proof verification, compatibility proof-to-hash conversion, and legacy
//! threshold calculation.

use anyhow::{Context, Result, bail, ensure};
use std::os::raw::{c_int, c_uchar, c_ulonglong};
use std::sync::OnceLock;
use zeroize::Zeroizing;

/// Size in bytes of a Taraxa VRF public key.
pub const VRF_PUBLIC_KEY_BYTES: usize = 32;
/// Size in bytes of a Taraxa VRF secret key.
pub const VRF_SECRET_KEY_BYTES: usize = 64;
/// Size in bytes of a Taraxa VRF proof.
pub const VRF_PROOF_BYTES: usize = 80;
/// Size in bytes of a Taraxa VRF output.
pub const VRF_OUTPUT_BYTES: usize = 64;

static INIT: OnceLock<c_int> = OnceLock::new();

#[link(name = "sodium", kind = "static")]
unsafe extern "C" {
    fn sodium_init() -> c_int;
    fn crypto_vrf_keypair_from_seed(
        pk: *mut c_uchar,
        sk: *mut c_uchar,
        seed: *const c_uchar,
    ) -> c_int;
    fn crypto_vrf_sk_to_pk(pk: *mut c_uchar, sk: *const c_uchar);
    fn crypto_vrf_is_valid_key(pk: *const c_uchar) -> c_int;
    fn crypto_vrf_prove(
        proof: *mut c_uchar,
        sk: *const c_uchar,
        message: *const c_uchar,
        message_len: c_ulonglong,
    ) -> c_int;
    fn crypto_vrf_verify(
        output: *mut c_uchar,
        pk: *const c_uchar,
        proof: *const c_uchar,
        message: *const c_uchar,
        message_len: c_ulonglong,
    ) -> c_int;
    fn crypto_vrf_proof_to_hash(output: *mut c_uchar, proof: *const c_uchar) -> c_int;
}

/// Initializes the underlying Taraxa VRF library once per process.
///
/// C++ callers normally initialize libsodium through `common::init`. Rust unit
/// tests and standalone bridge calls do not have that guarantee, so every
/// public VRF entrypoint calls this helper before invoking the C ABI.
pub fn initialize_vrf() -> Result<()> {
    // SAFETY: sodium_init has no preconditions. Retain its result so every
    // caller observes an initialization failure.
    let code = INIT.get_or_init(|| unsafe { sodium_init() });
    ensure!(*code != -1, "Taraxa VRF library initialization failed");
    Ok(())
}

/// Derives a VRF public key from a 64-byte secret key.
///
/// Inputs:
/// - `secret_key`: Taraxa VRF secret key bytes.
///
/// Output:
/// - 32-byte public key bytes matching C++ `getVrfPublicKey`.
pub fn public_key_from_secret(secret_key: &[u8]) -> Result<[u8; VRF_PUBLIC_KEY_BYTES]> {
    initialize_vrf()?;
    let secret_key = secret_key_array(secret_key)?;
    let mut public_key = [0_u8; VRF_PUBLIC_KEY_BYTES];
    // SAFETY: array lengths match the Taraxa VRF ABI constants and pointers are
    // valid for the duration of the call.
    unsafe {
        crypto_vrf_sk_to_pk(public_key.as_mut_ptr(), secret_key.as_ptr());
    }
    Ok(public_key)
}

/// Derive the Taraxa public key and 64-byte secret from a 32-byte seed.
/// The caller owns the zeroizing secret on success.
pub fn keypair_from_seed(
    seed: &[u8; 32],
) -> Result<(
    [u8; VRF_PUBLIC_KEY_BYTES],
    Zeroizing<[u8; VRF_SECRET_KEY_BYTES]>,
)> {
    initialize_vrf()?;
    let mut public = [0; VRF_PUBLIC_KEY_BYTES];
    let mut secret = Zeroizing::new([0; VRF_SECRET_KEY_BYTES]);
    // SAFETY: all three buffers have the exact lengths required by the ABI.
    let code = unsafe {
        crypto_vrf_keypair_from_seed(public.as_mut_ptr(), secret.as_mut_ptr(), seed.as_ptr())
    };
    ensure!(code == 0, "VRF key derivation failed");
    Ok((public, secret))
}

/// Returns the public key derived from the seed in a 64-byte Taraxa secret key.
/// Rejects an invalid length, derivation failure, or a stored public key that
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

/// Returns whether a 32-byte VRF public key is accepted by the Taraxa VRF ABI.
pub fn is_valid_public_key(public_key: &[u8]) -> Result<bool> {
    initialize_vrf()?;
    let public_key = public_key_array(public_key)?;
    // SAFETY: array length matches the Taraxa VRF ABI constant and the pointer
    // is valid for the duration of the call.
    Ok(unsafe { crypto_vrf_is_valid_key(public_key.as_ptr()) == 1 })
}

/// Creates a VRF proof for `message` using a 64-byte secret key.
///
/// This mirrors C++ `getVrfProof`: success is reported by the C function
/// returning zero.
pub fn prove(secret_key: &[u8], message: &[u8]) -> Result<[u8; VRF_PROOF_BYTES]> {
    initialize_vrf()?;
    let secret_key = secret_key_array(secret_key)?;
    let mut proof = [0_u8; VRF_PROOF_BYTES];
    // SAFETY: array lengths match ABI constants and message pointer/length are
    // borrowed from an immutable slice for the duration of the call.
    let code = unsafe {
        crypto_vrf_prove(
            proof.as_mut_ptr(),
            secret_key.as_ptr(),
            message.as_ptr(),
            message
                .len()
                .try_into()
                .context("VRF message length does not fit C ABI")?,
        )
    };
    ensure!(code == 0, "VRF proof creation failed");
    Ok(proof)
}

/// Verifies a VRF proof and returns the 64-byte VRF output on success.
///
/// Inputs:
/// - `public_key`: 32-byte Taraxa VRF public key.
/// - `proof`: 80-byte Taraxa VRF proof.
/// - `message`: message bytes used by the prover.
///
/// Output:
/// - `Ok(Some(output))` when strict proof verification succeeds.
/// - `Ok(None)` when peer-controlled proof data is invalid.
/// - `Err(_)` when caller-provided shapes or runtime invariants are invalid.
pub fn verify_output(
    public_key: &[u8],
    proof: &[u8],
    message: &[u8],
) -> Result<Option<[u8; VRF_OUTPUT_BYTES]>> {
    initialize_vrf()?;
    let public_key = public_key_array(public_key)?;
    let proof = proof_array(proof)?;
    let mut output = [0_u8; VRF_OUTPUT_BYTES];
    // SAFETY: array lengths match ABI constants and message pointer/length are
    // borrowed from an immutable slice for the duration of the call.
    let code = unsafe {
        crypto_vrf_verify(
            output.as_mut_ptr(),
            public_key.as_ptr(),
            proof.as_ptr(),
            message.as_ptr(),
            message
                .len()
                .try_into()
                .context("VRF message length does not fit C ABI")?,
        )
    };
    Ok((code == 0).then_some(output))
}

/// Converts a VRF proof to its output without strict public-key verification.
///
/// Returns an error for an incorrect length or a proof that the native library
/// cannot decode. Compatibility callers use this function to hash a proof
/// without checking its public key or message.
pub fn proof_to_hash(proof: &[u8]) -> Result<[u8; VRF_OUTPUT_BYTES]> {
    initialize_vrf()?;
    let proof = proof_array(proof)?;
    let mut output = [0_u8; VRF_OUTPUT_BYTES];
    // SAFETY: array lengths match ABI constants and pointers are valid for the
    // duration of the call.
    let code = unsafe { crypto_vrf_proof_to_hash(output.as_mut_ptr(), proof.as_ptr()) };
    ensure!(code == 0, "VRF proof-to-hash conversion failed");
    Ok(output)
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
    fn empty_message_matches_vendored_vrf_vector() {
        // First vector in taraxa-vrf/test/default/vrf.c.
        const SEED: [u8; 32] = [
            0x9d, 0x61, 0xb1, 0x9d, 0xef, 0xfd, 0x5a, 0x60, 0xba, 0x84, 0x4a, 0xf4, 0x92, 0xec,
            0x2c, 0xc4, 0x44, 0x49, 0xc5, 0x69, 0x7b, 0x32, 0x69, 0x19, 0x70, 0x3b, 0xac, 0x03,
            0x1c, 0xae, 0x7f, 0x60,
        ];
        const PUBLIC_KEY: [u8; VRF_PUBLIC_KEY_BYTES] = [
            0xd7, 0x5a, 0x98, 0x01, 0x82, 0xb1, 0x0a, 0xb7, 0xd5, 0x4b, 0xfe, 0xd3, 0xc9, 0x64,
            0x07, 0x3a, 0x0e, 0xe1, 0x72, 0xf3, 0xda, 0xa6, 0x23, 0x25, 0xaf, 0x02, 0x1a, 0x68,
            0xf7, 0x07, 0x51, 0x1a,
        ];
        const PROOF: [u8; VRF_PROOF_BYTES] = [
            0xb6, 0xb4, 0x69, 0x9f, 0x87, 0xd5, 0x61, 0x26, 0xc9, 0x11, 0x7a, 0x7d, 0xa5, 0x5b,
            0xd0, 0x08, 0x52, 0x46, 0xf4, 0xc5, 0x6d, 0xbc, 0x95, 0xd2, 0x01, 0x72, 0x61, 0x2e,
            0x9d, 0x38, 0xe8, 0xd7, 0xca, 0x65, 0xe5, 0x73, 0xa1, 0x26, 0xed, 0x88, 0xd4, 0xe3,
            0x0a, 0x46, 0xf8, 0x0a, 0x66, 0x68, 0x54, 0xd6, 0x75, 0xcf, 0x3b, 0xa8, 0x1d, 0xe0,
            0xde, 0x04, 0x3c, 0x37, 0x74, 0xf0, 0x61, 0x56, 0x0f, 0x55, 0xed, 0xc2, 0x56, 0xa7,
            0x87, 0xaf, 0xe7, 0x01, 0x67, 0x7c, 0x0f, 0x60, 0x29, 0x00,
        ];
        const OUTPUT: [u8; VRF_OUTPUT_BYTES] = [
            0x5b, 0x49, 0xb5, 0x54, 0xd0, 0x5c, 0x0c, 0xd5, 0xa5, 0x32, 0x53, 0x76, 0xb3, 0x38,
            0x7d, 0xe5, 0x9d, 0x92, 0x4f, 0xd1, 0xe1, 0x3d, 0xed, 0x44, 0x64, 0x8a, 0xb3, 0x3c,
            0x21, 0x34, 0x9a, 0x60, 0x3f, 0x25, 0xb8, 0x4e, 0xc5, 0xed, 0x88, 0x79, 0x95, 0xb3,
            0x3d, 0xa5, 0xe3, 0xbf, 0xcb, 0x87, 0xcd, 0x2f, 0x64, 0x52, 0x1c, 0x4c, 0x62, 0xcf,
            0x82, 0x5c, 0xff, 0xab, 0xbe, 0x5d, 0x31, 0xcc,
        ];

        let (public_key, secret) = keypair_from_seed(&SEED).unwrap();
        assert_eq!(public_key, PUBLIC_KEY);
        assert!(is_valid_public_key(&public_key).unwrap());
        assert_eq!(prove(secret.as_slice(), b"").unwrap(), PROOF);
        assert_eq!(
            verify_output(&public_key, &PROOF, b"").unwrap(),
            Some(OUTPUT)
        );
        assert!(verify_output(&public_key[..31], &PROOF, b"").is_err());
        assert!(verify_output(&public_key, &PROOF[..79], b"").is_err());
        assert_eq!(proof_to_hash(&PROOF).unwrap(), OUTPUT);
        assert_eq!(verify_output(&public_key, &PROOF, b"other").unwrap(), None);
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

        assert_eq!(threshold_from_output(&output, 0), 0x1234);
        assert_eq!(threshold_from_output(&output, 1), 0x1234);
        assert_eq!(threshold_from_output(&output, 3), 0x1234);
        assert_eq!(threshold_from_output(&output, 6), 0x080c);
    }
}
