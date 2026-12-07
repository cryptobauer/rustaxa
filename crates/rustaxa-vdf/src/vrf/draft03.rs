//! Draft-03 point encoding, proof construction, and verification.
//! Wallets contain a seed followed by the stored public key.

#![deny(deprecated)]
#![deny(unsafe_code)]
use crypto_bigint::{U256, const_monty_params, modular::ConstMontyForm};
use curve25519_dalek::traits::VartimeMultiscalarMul;
use curve25519_dalek::{EdwardsPoint, MontgomeryPoint};
use curve25519_dalek::{Scalar, edwards::CompressedEdwardsY};
use sha2::{Digest, Sha512};
use zeroize::{Zeroize, Zeroizing};

const_monty_params!(
    Prime,
    U256,
    "7fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffed"
);
type Field = ConstMontyForm<Prime, { U256::LIMBS }>;

/// Map the public first half of the draft-03 digest to its cofactored Edwards point.
fn map(mut input: [u8; 32]) -> Option<EdwardsPoint> {
    input[31] &= 0x7f;
    let r = Field::new(&U256::from_le_slice(&input));
    let a = Field::new(&U256::from_u64(486662));
    let denominator = Field::ONE + r.square().double();
    let u = -a * Option::<Field>::from(denominator.invert())?;
    // Elligator2 selects the first Montgomery coordinate that lifts to the curve.
    // The input is public. Draft-03 fixes the Edwards x sign to zero.
    let lift = |x: Field| MontgomeryPoint(x.retrieve().to_le_bytes().into()).to_edwards(0);
    let point = lift(u).or_else(|| lift(-u - a))?;
    Some(point.mul_by_cofactor())
}

/// Decode the legacy masked y range. Preserve the sign-bit behavior for x = 0.
fn point(bytes: &[u8; 32]) -> Option<EdwardsPoint> {
    let mut y = *bytes;
    y[31] &= 127;
    let p = U256::from_be_hex("7fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffed");
    if U256::from_le_slice(&y) >= p {
        return None;
    }
    CompressedEdwardsY(*bytes).decompress()
}

fn hash_point(key: &EdwardsPoint, message: &[u8]) -> Option<EdwardsPoint> {
    let digest = Sha512::new()
        .chain_update([4, 1])
        .chain_update(key.compress().as_bytes())
        .chain_update(message)
        .finalize();
    map(digest[..32].try_into().unwrap())
}

#[allow(
    clippy::chunks_exact_to_as_chunks,
    reason = "Keep the SHA-512 implementation used for release register and stack checks"
)]
mod short_sha512;
use short_sha512::secret_digest;

fn secret_scalar(expanded: &[u8; 64], out: &mut Scalar) {
    let mut bytes = Zeroizing::new([0; 32]);
    bytes.copy_from_slice(&expanded[..32]);
    bytes[0] &= 248;
    bytes[31] = (bytes[31] & 127) | 64;
    // Dalek returns a Copy scalar by value. Wipe its return slot after the transfer.
    let mut reduced = Scalar::from_bytes_mod_order(*bytes);
    *out = reduced;
    reduced.zeroize();
}

pub(super) fn wallet(seed: &[u8; 32]) -> Zeroizing<[u8; 64]> {
    let mut expanded = Zeroizing::new([0; 64]);
    secret_digest(seed, None, &mut expanded);
    let mut x = Zeroizing::new(Scalar::ZERO);
    secret_scalar(&expanded, &mut x);
    let pk = EdwardsPoint::mul_base(&x).compress();
    let mut result = Zeroizing::new([0; 64]);
    result[..32].copy_from_slice(seed);
    result[32..].copy_from_slice(pk.as_bytes());
    result
}

fn challenge(points: [&EdwardsPoint; 4]) -> [u8; 16] {
    let mut hash = Sha512::new().chain_update([4, 2]);
    for point in points {
        hash.update(point.compress().as_bytes());
    }
    hash.finalize()[..16].try_into().unwrap()
}

fn verification_challenge(points: [EdwardsPoint; 4]) -> [u8; 16] {
    let mut hash = Sha512::new().chain_update([4, 2]);
    for point in EdwardsPoint::compress_batch(&points) {
        hash.update(point.as_bytes());
    }
    hash.finalize()[..16].try_into().unwrap()
}

fn challenge_scalar(bytes: &[u8]) -> Scalar {
    let mut wide = [0; 32];
    wide[..16].copy_from_slice(bytes);
    Scalar::from_bytes_mod_order(wide)
}

#[allow(
    clippy::op_ref,
    reason = "Borrow secret scalars from their zeroizing owners during arithmetic"
)]
pub(super) fn prove(wallet: &[u8; 64], message: &[u8]) -> Option<[u8; 80]> {
    let mut key = point(wallet[32..].try_into().unwrap())?;
    let mut h = hash_point(&key, message)?;
    let mut expanded = Zeroizing::new([0; 64]);
    secret_digest(wallet.first_chunk().unwrap(), None, &mut expanded);
    let mut x = Zeroizing::new(Scalar::ZERO);
    secret_scalar(&expanded, &mut x);
    let mut gamma = &*x * &h;
    let mut digest = Zeroizing::new([0; 64]);
    secret_digest(
        expanded.last_chunk().unwrap(),
        Some(h.compress().as_bytes()),
        &mut digest,
    );
    let mut nonce = Zeroizing::new(Scalar::ZERO);
    let mut reduced = Scalar::from_bytes_mod_order_wide(&digest);
    *nonce = reduced;
    reduced.zeroize();
    let mut nonce_base = EdwardsPoint::mul_base(&nonce);
    let mut nonce_h = &*nonce * &h;
    let c = challenge([&h, &gamma, &nonce_base, &nonce_h]);
    nonce_base.zeroize();
    nonce_h.zeroize();
    h.zeroize();
    key.zeroize();
    let mut product = Zeroizing::new(Scalar::ZERO);
    let mut intermediate = challenge_scalar(&c) * &*x;
    *product = intermediate;
    intermediate.zeroize();
    let s = &*product + &*nonce;
    let mut proof = [0; 80];
    proof[..32].copy_from_slice(gamma.compress().as_bytes());
    proof[32..48].copy_from_slice(&c);
    proof[48..].copy_from_slice(s.as_bytes());
    gamma.zeroize();
    Some(proof)
}

fn output(gamma: &EdwardsPoint) -> [u8; 64] {
    Sha512::new()
        .chain_update([4, 3])
        .chain_update(gamma.mul_by_cofactor().compress().as_bytes())
        .finalize()
        .into()
}

pub(super) fn proof_to_hash(proof: &[u8; 80]) -> Option<[u8; 64]> {
    Some(output(&point(proof[..32].try_into().unwrap())?))
}

fn admitted_key(bytes: &[u8; 32]) -> Option<EdwardsPoint> {
    point(bytes).filter(|pk| !pk.is_small_order())
}

pub(super) fn is_valid_key(bytes: &[u8; 32]) -> bool {
    admitted_key(bytes).is_some()
}

pub(super) fn verify(pk: &[u8; 32], proof: &[u8; 80], message: &[u8]) -> Option<[u8; 64]> {
    let key = admitted_key(pk)?;
    let gamma = point(proof[..32].try_into().unwrap())?;
    let c = challenge_scalar(&proof[32..48]);
    let s = Scalar::from_bytes_mod_order(proof[48..].try_into().unwrap());
    let h = hash_point(&key, message)?;
    let (u, v) = verification_points(key, gamma, h, c, s);
    (verification_challenge([h, gamma, u, v]) == proof[32..48]).then(|| output(&gamma))
}

fn verification_points(
    key: EdwardsPoint,
    gamma: EdwardsPoint,
    h: EdwardsPoint,
    c: Scalar,
    s: Scalar,
) -> (EdwardsPoint, EdwardsPoint) {
    // Verification uses public scalars. Negate the points because reducing a
    // negative scalar modulo the prime group order can change torsion results.
    let u = EdwardsPoint::vartime_double_scalar_mul_basepoint(&c, &-key, &s);
    let v = EdwardsPoint::vartime_multiscalar_mul([s, c], [h, -gamma]);
    (u, v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simultaneous_multiplication_preserves_mixed_order_points() {
        use curve25519_dalek::constants::{ED25519_BASEPOINT_POINT, EIGHT_TORSION};

        let h = Scalar::from(13_u64) * ED25519_BASEPOINT_POINT;
        let s = Scalar::from_bytes_mod_order([0xff; 32]);
        for (i, torsion) in EIGHT_TORSION.into_iter().enumerate() {
            let key = ED25519_BASEPOINT_POINT + torsion;
            let gamma = h + EIGHT_TORSION[(i + 1) % EIGHT_TORSION.len()];
            for c in [Scalar::ZERO, Scalar::ONE, challenge_scalar(&[0xff; 16])] {
                let (u, v) = verification_points(key, gamma, h, c, s);
                assert_eq!(u, EdwardsPoint::mul_base(&s) - c * key);
                assert_eq!(v, s * h - c * gamma);
            }
        }
    }

    #[test]
    fn batch_challenge_preserves_encoded_points_with_torsion() {
        use curve25519_dalek::constants::{ED25519_BASEPOINT_POINT, EIGHT_TORSION};

        let h = Scalar::from(13_u64) * ED25519_BASEPOINT_POINT;
        for (i, torsion) in EIGHT_TORSION.into_iter().enumerate() {
            let gamma = ED25519_BASEPOINT_POINT + torsion;
            let u = torsion;
            let v = h - EIGHT_TORSION[(i + 1) % EIGHT_TORSION.len()];
            assert_eq!(
                verification_challenge([h, gamma, u, v]),
                challenge([&h, &gamma, &u, &v]),
            );
        }
    }

    #[test]
    fn secret_hash_matches_sha512_for_both_signer_inputs() {
        let seed = std::array::from_fn(|i| i as u8);
        let point = std::array::from_fn(|i| (i + 32) as u8);
        let mut expanded = [0; 64];
        secret_digest(&seed, None, &mut expanded);
        assert_eq!(expanded[..], Sha512::digest(seed)[..]);

        let prefix = expanded.last_chunk::<32>().unwrap();
        let mut nonce_digest = [0; 64];
        secret_digest(prefix, Some(&point), &mut nonce_digest);
        let expected = Sha512::new()
            .chain_update(prefix)
            .chain_update(point)
            .finalize();
        assert_eq!(nonce_digest[..], expected[..]);
    }
}
