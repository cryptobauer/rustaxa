//! Exact input checks and group operations for the historical BLS precompiles.

use num_bigint::{BigInt, BigUint, Sign};
use revm::precompile::{PrecompileHalt, bls12_381};

use super::{
    BlsPrecompile, G1_ADD_INPUT_LENGTH, G1_LENGTH, G1_MUL_INPUT_LENGTH, G2_ADD_INPUT_LENGTH,
    G2_LENGTH, G2_MUL_INPUT_LENGTH, MAP_G1_INPUT_LENGTH, MAP_G2_INPUT_LENGTH, PAIRING_INPUT_LENGTH,
    SCALAR_LENGTH,
};

/// Validates the encoded input and executes its selected BLS operation.
pub(super) fn run_primitive(
    primitive: BlsPrecompile,
    input: &[u8],
) -> Result<Vec<u8>, PrecompileHalt> {
    match primitive {
        BlsPrecompile::G1Add => exact_length(input, G1_ADD_INPUT_LENGTH)
            .and_then(|_| {
                g1_add(
                    input[..G1_LENGTH].try_into().unwrap(),
                    input[G1_LENGTH..].try_into().unwrap(),
                )
            })
            .map(Vec::from),
        BlsPrecompile::G1Mul => {
            exact_length(input, G1_MUL_INPUT_LENGTH)?;
            g1_validate(input[..G1_LENGTH].try_into().unwrap())?;
            match bls12_381::g1_msm::g1_msm(input, u64::MAX) {
                Ok(output) => Ok(output.bytes.into()),
                Err(PrecompileHalt::Bls12381G1NotInSubgroup) => g1_scalar_mul(
                    input[..G1_LENGTH].try_into().unwrap(),
                    input[G1_LENGTH..].try_into().unwrap(),
                )
                .map(Vec::from),
                Err(error) => Err(error),
            }
        }
        BlsPrecompile::G1MultiExp => {
            validate_multiexp_length(input, G1_MUL_INPUT_LENGTH, true)?;
            for pair in input.as_chunks::<G1_MUL_INPUT_LENGTH>().0 {
                g1_validate(pair[..G1_LENGTH].try_into().unwrap())?;
            }
            match bls12_381::g1_msm::g1_msm(input, u64::MAX) {
                Ok(output) => Ok(output.bytes.into()),
                Err(PrecompileHalt::Bls12381G1NotInSubgroup) => g1_multiexp(input).map(Vec::from),
                Err(error) => Err(error),
            }
        }
        BlsPrecompile::G2Add => exact_length(input, G2_ADD_INPUT_LENGTH)
            .and_then(|_| {
                g2_add(
                    input[..G2_LENGTH].try_into().unwrap(),
                    input[G2_LENGTH..].try_into().unwrap(),
                )
            })
            .map(Vec::from),
        BlsPrecompile::G2Mul => {
            exact_length(input, G2_MUL_INPUT_LENGTH)?;
            g2_validate(input[..G2_LENGTH].try_into().unwrap())?;
            match bls12_381::g2_msm::g2_msm(input, u64::MAX) {
                Ok(output) => Ok(output.bytes.into()),
                Err(PrecompileHalt::Bls12381G2NotInSubgroup) => g2_scalar_mul(
                    input[..G2_LENGTH].try_into().unwrap(),
                    input[G2_LENGTH..].try_into().unwrap(),
                )
                .map(Vec::from),
                Err(error) => Err(error),
            }
        }
        BlsPrecompile::G2MultiExp => {
            validate_multiexp_length(input, G2_MUL_INPUT_LENGTH, false)?;
            for pair in input.as_chunks::<G2_MUL_INPUT_LENGTH>().0 {
                g2_validate(pair[..G2_LENGTH].try_into().unwrap())?;
            }
            match bls12_381::g2_msm::g2_msm(input, u64::MAX) {
                Ok(output) => Ok(output.bytes.into()),
                Err(PrecompileHalt::Bls12381G2NotInSubgroup) => g2_multiexp(input).map(Vec::from),
                Err(error) => Err(error),
            }
        }
        BlsPrecompile::Pairing => {
            if input.is_empty() || !input.len().is_multiple_of(PAIRING_INPUT_LENGTH) {
                return Err(PrecompileHalt::Bls12381PairingInputLength);
            }
            let result = bls12_381::pairing::pairing(input, u64::MAX);
            if result.is_err() {
                // REVM checks padding across the batch first. Go reports the first
                // pair that fails decoding or subgroup validation in input order.
                for pair in input.as_chunks::<PAIRING_INPUT_LENGTH>().0 {
                    g1_validate(pair[..G1_LENGTH].try_into().unwrap())?;
                    g2_validate(pair[G1_LENGTH..].try_into().unwrap())?;
                    bls12_381::pairing::pairing(pair, u64::MAX)?;
                }
            }
            result.map(|output| output.bytes.into())
        }
        BlsPrecompile::MapG1 => {
            exact_length(input, MAP_G1_INPUT_LENGTH)?;
            validate_padded_fp(input)?;
            bls12_381::map_fp_to_g1::map_fp_to_g1(input, u64::MAX).map(|output| output.bytes.into())
        }
        BlsPrecompile::MapG2 => {
            exact_length(input, MAP_G2_INPUT_LENGTH)?;
            validate_padded_fp(&input[..64])?;
            validate_padded_fp(&input[64..])?;
            bls12_381::map_fp2_to_g2::map_fp2_to_g2(input, u64::MAX)
                .map(|output| output.bytes.into())
        }
    }
}

fn exact_length(input: &[u8], expected: usize) -> Result<(), PrecompileHalt> {
    if input.len() == expected {
        Ok(())
    } else {
        Err(PrecompileHalt::Bls12381ScalarInputLength)
    }
}

fn validate_multiexp_length(
    input: &[u8],
    element_length: usize,
    is_g1: bool,
) -> Result<(), PrecompileHalt> {
    if !input.is_empty() && input.len().is_multiple_of(element_length) {
        Ok(())
    } else if is_g1 {
        Err(PrecompileHalt::Bls12381G1MsmInputLength)
    } else {
        Err(PrecompileHalt::Bls12381G2MsmInputLength)
    }
}

fn g1_add(a: &[u8; G1_LENGTH], b: &[u8; G1_LENGTH]) -> Result<[u8; G1_LENGTH], PrecompileHalt> {
    g1_validate(a)?;
    g1_validate(b)?;
    g1_add_raw(a, b)
}

fn g1_validate(point: &[u8; G1_LENGTH]) -> Result<(), PrecompileHalt> {
    validate_padded_fp(&point[..64])?;
    validate_padded_fp(&point[64..])?;
    g1_add_raw(point, &[0; G1_LENGTH]).map(|_| ())
}

fn g1_add_raw(a: &[u8; G1_LENGTH], b: &[u8; G1_LENGTH]) -> Result<[u8; G1_LENGTH], PrecompileHalt> {
    let mut input = [0_u8; G1_ADD_INPUT_LENGTH];
    input[..G1_LENGTH].copy_from_slice(a);
    input[G1_LENGTH..].copy_from_slice(b);
    let output = bls12_381::g1_add::g1_add(&input, u64::MAX)?;
    Ok(output.bytes.as_ref().try_into().unwrap())
}

fn g2_add(a: &[u8; G2_LENGTH], b: &[u8; G2_LENGTH]) -> Result<[u8; G2_LENGTH], PrecompileHalt> {
    g2_validate(a)?;
    g2_validate(b)?;
    g2_add_raw(a, b)
}

fn g2_validate(point: &[u8; G2_LENGTH]) -> Result<(), PrecompileHalt> {
    for coordinate in point.as_chunks::<64>().0 {
        validate_padded_fp(coordinate)?;
    }
    g2_add_raw(point, &[0; G2_LENGTH]).map(|_| ())
}

const FIELD_MODULUS: [u8; 48] = [
    0x1a, 0x01, 0x11, 0xea, 0x39, 0x7f, 0xe6, 0x9a, 0x4b, 0x1b, 0xa7, 0xb6, 0x43, 0x4b, 0xac, 0xd7,
    0x64, 0x77, 0x4b, 0x84, 0xf3, 0x85, 0x12, 0xbf, 0x67, 0x30, 0xd2, 0xa0, 0xf6, 0xb0, 0xf6, 0x24,
    0x1e, 0xab, 0xff, 0xfe, 0xb1, 0x53, 0xff, 0xff, 0xb9, 0xfe, 0xff, 0xff, 0xff, 0xff, 0xaa, 0xab,
];

fn validate_padded_fp(input: &[u8]) -> Result<(), PrecompileHalt> {
    if input[..16].iter().any(|byte| *byte != 0) {
        return Err(PrecompileHalt::Bls12381FpPaddingInvalid);
    }
    if &input[16..] >= FIELD_MODULUS.as_slice() {
        return Err(PrecompileHalt::NonCanonicalFp);
    }
    Ok(())
}

fn g2_add_raw(a: &[u8; G2_LENGTH], b: &[u8; G2_LENGTH]) -> Result<[u8; G2_LENGTH], PrecompileHalt> {
    let mut input = [0_u8; G2_ADD_INPUT_LENGTH];
    input[..G2_LENGTH].copy_from_slice(a);
    input[G2_LENGTH..].copy_from_slice(b);
    let output = bls12_381::g2_add::g2_add(&input, u64::MAX)?;
    Ok(output.bytes.as_ref().try_into().unwrap())
}

fn g1_scalar_mul(
    point: &[u8; G1_LENGTH],
    scalar: &[u8; SCALAR_LENGTH],
) -> Result<[u8; G1_LENGTH], PrecompileHalt> {
    let validated = g1_add_raw(point, &[0; G1_LENGTH])?;
    let (p_scalar, phi_scalar) = split_go_scalar(scalar);
    let p_point = if p_scalar.sign() == Sign::Minus {
        g1_negate(validated)
    } else {
        validated
    };
    let p_product = g1_unsigned_mul(&p_point, p_scalar.magnitude())?;
    let phi_point = g1_phi(validated);
    let phi_point = if phi_scalar.sign() == Sign::Minus {
        g1_negate(phi_point)
    } else {
        phi_point
    };
    let phi_product = g1_unsigned_mul(&phi_point, phi_scalar.magnitude())?;
    g1_add_raw(&p_product, &phi_product)
}

fn g1_unsigned_mul(
    point: &[u8; G1_LENGTH],
    scalar: &BigUint,
) -> Result<[u8; G1_LENGTH], PrecompileHalt> {
    let mut result = [0_u8; G1_LENGTH];
    let scalar = scalar.to_bytes_be();
    let Some(first_byte) = scalar.iter().position(|byte| *byte != 0) else {
        return Ok(result);
    };
    for (byte_index, byte) in scalar.iter().enumerate().skip(first_byte) {
        let first_bit = if byte_index == first_byte {
            7 - byte.leading_zeros() as usize
        } else {
            7
        };
        for bit in (0..=first_bit).rev() {
            result = g1_add_raw(&result, &result)?;
            if byte & (1 << bit) != 0 {
                result = g1_add_raw(&result, point)?;
            }
        }
    }
    Ok(result)
}

fn g2_scalar_mul(
    point: &[u8; G2_LENGTH],
    scalar: &[u8; SCALAR_LENGTH],
) -> Result<[u8; G2_LENGTH], PrecompileHalt> {
    let validated = g2_add_raw(point, &[0; G2_LENGTH])?;
    let (p_scalar, phi_scalar) = split_go_scalar(scalar);
    let p_point = if p_scalar.sign() == Sign::Minus {
        g2_negate(validated)
    } else {
        validated
    };
    let p_product = g2_unsigned_mul(&p_point, p_scalar.magnitude())?;
    let phi_point = g2_phi(validated);
    let phi_point = if phi_scalar.sign() == Sign::Minus {
        g2_negate(phi_point)
    } else {
        phi_point
    };
    let phi_product = g2_unsigned_mul(&phi_point, phi_scalar.magnitude())?;
    g2_add_raw(&p_product, &phi_product)
}

fn g2_unsigned_mul(
    point: &[u8; G2_LENGTH],
    scalar: &BigUint,
) -> Result<[u8; G2_LENGTH], PrecompileHalt> {
    let mut result = [0_u8; G2_LENGTH];
    let scalar = scalar.to_bytes_be();
    let Some(first_byte) = scalar.iter().position(|byte| *byte != 0) else {
        return Ok(result);
    };
    for (byte_index, byte) in scalar.iter().enumerate().skip(first_byte) {
        let first_bit = if byte_index == first_byte {
            7 - byte.leading_zeros() as usize
        } else {
            7
        };
        for bit in (0..=first_bit).rev() {
            result = g2_add_raw(&result, &result)?;
            if byte & (1 << bit) != 0 {
                result = g2_add_raw(&result, point)?;
            }
        }
    }
    Ok(result)
}

fn split_go_scalar(input: &[u8; SCALAR_LENGTH]) -> (BigInt, BigInt) {
    // gnark-crypto v0.12.1 derives these rather than publishing them. For the
    // subgroup order r and eigenvalue L, r = L² + L + 1 and floor(sqrt(r)) = L.
    // PrecomputeLattice's strictly-greater loop therefore does not run and its
    // remaining statements give V1=(L,-1), V2=(1,L+1), determinant +r and the
    // rounded 2^512/r coefficients below. The exact signs and vector order
    // matter for on-curve points outside the subgroup: single-multiply accepts
    // those points, and the endomorphism is not ordinary scalar reduction.
    let s = BigInt::from_biguint(Sign::Plus, BigUint::from_bytes_be(input));
    let v1 = [
        decimal_bigint("228988810152649578064853576960394133503"),
        BigInt::from(-1_i8),
    ];
    let v2 = [
        BigInt::from(1_u8),
        decimal_bigint("228988810152649578064853576960394133504"),
    ];
    let b1 = decimal_bigint(
        "58552240701214274452021999096850125581542494224669441691648594964201968916268199467788850628613995194398422433283175",
    );
    let b2 = decimal_bigint(
        "-255699135089535202043525422716183576215815630510683217819334674386498370757523",
    );
    let k1 = (&s * b1) >> 512;
    let k2 = (-(&s * b2)) >> 512;
    let closest_0 = &k1 * &v1[0] + &k2 * &v2[0];
    let closest_1: BigInt = k1 * &v1[1] + k2 * &v2[1];
    (s - closest_0, -closest_1)
}

fn decimal_bigint(value: &str) -> BigInt {
    BigInt::parse_bytes(value.as_bytes(), 10).expect("pinned BLS GLV integer")
}

fn field_modulus() -> BigUint {
    BigUint::from_bytes_be(&FIELD_MODULUS)
}

fn transform_fp(point: &mut [u8], offset: usize, multiplier: &BigUint) {
    let modulus = field_modulus();
    let value = BigUint::from_bytes_be(&point[offset..offset + 48]);
    let encoded = (value * multiplier % &modulus).to_bytes_be();
    point[offset..offset + 48].fill(0);
    point[offset + 48 - encoded.len()..offset + 48].copy_from_slice(&encoded);
}

fn negate_fp(point: &mut [u8], offset: usize) {
    let modulus = field_modulus();
    let value = BigUint::from_bytes_be(&point[offset..offset + 48]);
    if value == BigUint::from(0_u8) {
        return;
    }
    let encoded = (modulus - value).to_bytes_be();
    point[offset..offset + 48].fill(0);
    point[offset + 48 - encoded.len()..offset + 48].copy_from_slice(&encoded);
}

fn g1_phi(mut point: [u8; G1_LENGTH]) -> [u8; G1_LENGTH] {
    let root = BigUint::parse_bytes(
        b"4002409555221667392624310435006688643935503118305586438271171395842971157480381377015405980053539358417135540939436",
        10,
    )
    .expect("BLS G1 third root");
    transform_fp(&mut point, 16, &root);
    point
}

fn g2_phi(mut point: [u8; G2_LENGTH]) -> [u8; G2_LENGTH] {
    let modulus = field_modulus();
    let g1_root = BigUint::parse_bytes(
        b"4002409555221667392624310435006688643935503118305586438271171395842971157480381377015405980053539358417135540939436",
        10,
    )
    .expect("BLS G1 third root");
    let root = &g1_root * &g1_root % modulus;
    transform_fp(&mut point, 16, &root);
    transform_fp(&mut point, 80, &root);
    point
}

fn g1_negate(mut point: [u8; G1_LENGTH]) -> [u8; G1_LENGTH] {
    if point.iter().any(|byte| *byte != 0) {
        negate_fp(&mut point, 80);
    }
    point
}

fn g2_negate(mut point: [u8; G2_LENGTH]) -> [u8; G2_LENGTH] {
    if point.iter().any(|byte| *byte != 0) {
        negate_fp(&mut point, 144);
        negate_fp(&mut point, 208);
    }
    point
}

fn reduced_scalar(input: &[u8; SCALAR_LENGTH]) -> [u8; SCALAR_LENGTH] {
    let modulus = BigUint::parse_bytes(
        b"52435875175126190479447740508185965837690552500527637822603658699938581184513",
        10,
    )
    .expect("BLS subgroup order");
    let bytes = (BigUint::from_bytes_be(input) % modulus).to_bytes_be();
    let mut result = [0_u8; SCALAR_LENGTH];
    result[SCALAR_LENGTH - bytes.len()..].copy_from_slice(&bytes);
    result
}

fn g1_multiexp(input: &[u8]) -> Result<[u8; G1_LENGTH], PrecompileHalt> {
    let mut result = [0_u8; G1_LENGTH];
    for pair in input.as_chunks::<G1_MUL_INPUT_LENGTH>().0 {
        let point = pair[..G1_LENGTH].try_into().unwrap();
        let scalar = reduced_scalar(pair[G1_LENGTH..].try_into().unwrap());
        let validated = g1_add_raw(point, &[0; G1_LENGTH])?;
        let product = g1_unsigned_mul(&validated, &BigUint::from_bytes_be(&scalar))?;
        result = g1_add_raw(&result, &product)?;
    }
    Ok(result)
}

fn g2_multiexp(input: &[u8]) -> Result<[u8; G2_LENGTH], PrecompileHalt> {
    let mut result = [0_u8; G2_LENGTH];
    for pair in input.as_chunks::<G2_MUL_INPUT_LENGTH>().0 {
        let point = pair[..G2_LENGTH].try_into().unwrap();
        let scalar = reduced_scalar(pair[G2_LENGTH..].try_into().unwrap());
        let validated = g2_add_raw(point, &[0; G2_LENGTH])?;
        let product = g2_unsigned_mul(&validated, &BigUint::from_bytes_be(&scalar))?;
        result = g2_add_raw(&result, &product)?;
    }
    Ok(result)
}
