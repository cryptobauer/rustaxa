//! Decodes and validates native validator registration and info updates.

use super::*;

pub(super) fn decode_dpos_register_validator(
    input: &[u8],
    owner: [u8; 20],
) -> Result<DposRegistration, anyhow::Error> {
    if input.len() < 4 {
        anyhow::bail!("Rust FinalChain::finalize DPoS transaction input is missing selector");
    }
    let mut selector = [0u8; 4];
    selector.copy_from_slice(&input[..4]);
    if selector != DPOS_REGISTER_VALIDATOR_SELECTOR {
        anyhow::bail!(
            "Rust FinalChain::finalize unsupported DPoS selector 0x{}",
            selector_hex(selector)
        );
    }
    let head_len = 4 + 6 * 32;
    if input.len() < head_len {
        anyhow::bail!("registerValidator input is shorter than selector plus ABI head");
    }

    let validator = decode_abi_address_argument(input, "registerValidator(address,...)")?;
    let proof_offset = decode_abi_word_as_usize(input, 4 + 32, "registerValidator proof offset")?;
    let vrf_key_offset =
        decode_abi_word_as_usize(input, 4 + 2 * 32, "registerValidator VRF key offset")?;
    let commission = decode_abi_word_as_u16(input, 4 + 3 * 32, "registerValidator commission")?;
    let description_offset =
        decode_abi_word_as_usize(input, 4 + 4 * 32, "registerValidator description offset")?;
    let endpoint_offset =
        decode_abi_word_as_usize(input, 4 + 5 * 32, "registerValidator endpoint offset")?;
    let proof = decode_abi_dynamic_bytes(input, proof_offset, "registerValidator proof")?;
    let vrf_key = decode_abi_dynamic_bytes(input, vrf_key_offset, "registerValidator VRF key")?;

    Ok(DposRegistration {
        validator,
        stake: vec![],
        vrf_key,
        proof,
        metadata: DposValidatorMetadata {
            owner,
            commission,
            last_commission_change: 0,
            description: decode_abi_dynamic_bytes(
                input,
                description_offset,
                "registerValidator description",
            )?,
            endpoint: decode_abi_dynamic_bytes(
                input,
                endpoint_offset,
                "registerValidator endpoint",
            )?,
        },
    })
}

/// Classifies legacy validator-proof validation without collapsing recovery
/// library errors into the contract's address-mismatch error.
#[derive(Debug, Eq, PartialEq)]
pub(super) enum DposRegistrationProofValidation {
    Valid,
    WrongProof,
    RecoveryError(String),
}

pub(super) fn validate_dpos_registration_proof(
    proof: &[u8],
    validator: [u8; 20],
) -> Result<DposRegistrationProofValidation, anyhow::Error> {
    if proof.len() != 65 {
        return Ok(DposRegistrationProofValidation::WrongProof);
    }
    // The selected legacy no-CGO backend routes through btcec's compact
    // recovery format. It clears the compact-compression bit instead of
    // rejecting recovery bytes outside 27..=30, then reports its two possible
    // recovery errors verbatim.
    let adjusted_recovery_id = proof[64].wrapping_sub(27);
    let iteration = adjusted_recovery_id & !4;
    let curve_order = BigUint::parse_bytes(
        b"FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFEBAAEDCE6AF48A03BBFD25E8CD0364141",
        16,
    )
    .expect("valid secp256k1 order constant");
    let field_prime = BigUint::parse_bytes(
        b"FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFEFFFFFC2F",
        16,
    )
    .expect("valid secp256k1 field-prime constant");
    let raw_r = BigUint::from_bytes_be(&proof[..32]);
    let recovery_x = &curve_order * BigUint::from(iteration / 2) + &raw_r;
    if recovery_x >= field_prime {
        return Ok(DposRegistrationProofValidation::RecoveryError(
            "calculated Rx is larger than curve P".to_owned(),
        ));
    }
    let fixed_word = |value: &BigUint| {
        let bytes = value.to_bytes_be();
        let mut word = [0u8; 32];
        word[32 - bytes.len()..].copy_from_slice(&bytes);
        word
    };
    let recovery_x_word = fixed_word(&recovery_x);
    let mut compressed_recovery_point = [0u8; 33];
    compressed_recovery_point[0] = if iteration.is_multiple_of(2) { 2 } else { 3 };
    compressed_recovery_point[1..].copy_from_slice(&recovery_x_word);
    let recovery_point = match VerifyingKey::from_sec1_bytes(&compressed_recovery_point) {
        Ok(recovery_point) => ProjectivePoint::from(*recovery_point.as_affine()),
        Err(_) => {
            return Ok(DposRegistrationProofValidation::RecoveryError(
                "invalid square root".to_owned(),
            ));
        }
    };
    let mut message = [0u8; 32];
    {
        use tiny_keccak::{Hasher, Keccak};
        let mut hasher = Keccak::v256();
        hasher.update(&validator);
        hasher.finalize(&mut message);
    }

    let scalar_r = &raw_r % &curve_order;
    let scalar_s = BigUint::from_bytes_be(&proof[32..64]) % &curve_order;
    if scalar_r == BigUint::from(0u8) {
        anyhow::bail!("DPoS registration proof recovery scalar has no modular inverse");
    }
    let scalar_r = Option::<Scalar>::from(Scalar::from_repr(fixed_word(&scalar_r).into()))
        .expect("non-zero reduced registration proof r scalar");
    let inverse_r = Option::<Scalar>::from(scalar_r.invert())
        .expect("non-zero registration proof r scalar is invertible");
    let scalar_s = Option::<Scalar>::from(Scalar::from_repr(fixed_word(&scalar_s).into()))
        .expect("reduced registration proof s scalar");
    let message_scalar = BigUint::from_bytes_be(&message) % &curve_order;
    let message_scalar =
        Option::<Scalar>::from(Scalar::from_repr(fixed_word(&message_scalar).into()))
            .expect("reduced registration proof message scalar");
    let recovered =
        (recovery_point * scalar_s - ProjectivePoint::GENERATOR * message_scalar) * inverse_r;
    let uncompressed = if bool::from(recovered.is_identity()) {
        let mut identity = vec![0u8; 65];
        identity[0] = 4;
        identity
    } else {
        recovered
            .to_affine()
            .to_encoded_point(false)
            .as_bytes()
            .to_vec()
    };
    let mut recovered_address = [0u8; 20];
    {
        let mut pubkey_hash = [0u8; 32];
        use tiny_keccak::{Hasher, Keccak};
        let mut hasher = Keccak::v256();
        hasher.update(&uncompressed[1..]);
        hasher.finalize(&mut pubkey_hash);
        recovered_address.copy_from_slice(&pubkey_hash[12..]);
    }

    if validator == recovered_address {
        Ok(DposRegistrationProofValidation::Valid)
    } else {
        Ok(DposRegistrationProofValidation::WrongProof)
    }
}

pub(super) type DposValidatorInfoUpdate = ([u8; 20], Vec<u8>, Vec<u8>);

pub(super) fn decode_dpos_set_validator_info(
    input: &[u8],
) -> Result<DposValidatorInfoUpdate, anyhow::Error> {
    if input.len() < 4 + 3 * 32 {
        anyhow::bail!("setValidatorInfo input is shorter than selector plus ABI head");
    }
    let validator =
        decode_abi_address_argument_with_offset(input, 4, "setValidatorInfo validator")?;
    let description_offset =
        decode_abi_word_as_usize(input, 4 + 32, "setValidatorInfo description offset")?;
    let endpoint_offset =
        decode_abi_word_as_usize(input, 4 + 2 * 32, "setValidatorInfo endpoint offset")?;
    let description =
        decode_abi_dynamic_bytes(input, description_offset, "setValidatorInfo description")?;
    let endpoint = decode_abi_dynamic_bytes(input, endpoint_offset, "setValidatorInfo endpoint")?;
    Ok((validator, description, endpoint))
}
