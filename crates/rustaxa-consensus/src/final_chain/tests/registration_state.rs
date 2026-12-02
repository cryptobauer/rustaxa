use super::*;

#[test]
fn dpos_registration_proof_separates_recovery_errors_from_wrong_proof() {
    let validator = [0x71; 20];
    assert_eq!(
        validate_dpos_registration_proof(&[0u8; 64], validator).unwrap(),
        DposRegistrationProofValidation::WrongProof
    );

    let mut invalid_recovery_id = [0u8; 65];
    invalid_recovery_id[64] = 26;
    assert_eq!(
        validate_dpos_registration_proof(&invalid_recovery_id, validator).unwrap(),
        DposRegistrationProofValidation::RecoveryError(
            "calculated Rx is larger than curve P".to_owned()
        )
    );

    let mut invalid_signature = [0u8; 65];
    invalid_signature[64] = 27;
    assert_eq!(
        validate_dpos_registration_proof(&invalid_signature, validator).unwrap(),
        DposRegistrationProofValidation::RecoveryError("invalid square root".to_owned())
    );

    let signing_key = SigningKey::from_slice(&[0x73; 32]).unwrap();
    let signed_validator: [u8; 20] = address_from_signing_key(&signing_key).into();
    let mut proof = register_validator_proof(&signing_key, signed_validator, None);
    assert_eq!(
        validate_dpos_registration_proof(&proof, signed_validator).unwrap(),
        DposRegistrationProofValidation::Valid
    );
    proof[64] = proof[64].checked_add(4).unwrap();
    assert_eq!(
        validate_dpos_registration_proof(&proof, signed_validator).unwrap(),
        DposRegistrationProofValidation::Valid
    );

    let curve_order = BigUint::parse_bytes(
        b"FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFEBAAEDCE6AF48A03BBFD25E8CD0364141",
        16,
    )
    .unwrap();
    let curve_order_bytes = curve_order.to_bytes_be();
    let mut non_invertible_r = [0u8; 65];
    non_invertible_r[..32].copy_from_slice(&curve_order_bytes);
    non_invertible_r[63] = 1;
    non_invertible_r[64] = 27;
    assert!(
        validate_dpos_registration_proof(&non_invertible_r, validator)
            .unwrap_err()
            .to_string()
            .contains("no modular inverse")
    );

    let identity_hash = keccak256(&[0u8; 64]);
    let mut identity_validator = [0u8; 20];
    identity_validator.copy_from_slice(&identity_hash.as_bytes()[12..]);
    let generator = ProjectivePoint::GENERATOR
        .to_affine()
        .to_encoded_point(false);
    let mut identity_proof = [0u8; 65];
    identity_proof[..32].copy_from_slice(&generator.as_bytes()[1..33]);
    identity_proof[32..64].copy_from_slice(keccak256(&identity_validator).as_bytes());
    identity_proof[64] = 27 + (generator.as_bytes()[64] & 1);
    assert_eq!(
        validate_dpos_registration_proof(&identity_proof, identity_validator).unwrap(),
        DposRegistrationProofValidation::Valid
    );

    let mut zero_s_accepted = false;
    for private_key in 1u8..=64 {
        let mut private_key_bytes = [0u8; 32];
        private_key_bytes[31] = private_key;
        let signing_key = SigningKey::from_slice(&private_key_bytes).unwrap();
        let validator: [u8; 20] = address_from_signing_key(&signing_key).into();
        let message = keccak256(&validator);
        let message_scalar = BigUint::from_bytes_be(message.as_bytes()) % &curve_order;
        let mut message_word = [0u8; 32];
        let message_bytes = message_scalar.to_bytes_be();
        message_word[32 - message_bytes.len()..].copy_from_slice(&message_bytes);
        let message_scalar = Option::<Scalar>::from(Scalar::from_repr(message_word.into()))
            .expect("reduced test message scalar");
        let private_key_scalar =
            Option::<Scalar>::from(Scalar::from_repr(private_key_bytes.into()))
                .expect("valid test private key scalar");
        let r = -(message_scalar
            * Option::<Scalar>::from(private_key_scalar.invert())
                .expect("valid test private key inverse"));
        let r_bytes: [u8; 32] = r.to_bytes().into();
        let mut compressed_r = [0u8; 33];
        compressed_r[0] = 2;
        compressed_r[1..].copy_from_slice(&r_bytes);
        if VerifyingKey::from_sec1_bytes(&compressed_r).is_err() {
            continue;
        }

        let mut zero_s_proof = [0u8; 65];
        zero_s_proof[..32].copy_from_slice(&r_bytes);
        zero_s_proof[64] = 27;
        assert_eq!(
            validate_dpos_registration_proof(&zero_s_proof, validator).unwrap(),
            DposRegistrationProofValidation::Valid
        );
        zero_s_accepted = true;
        break;
    }
    assert!(
        zero_s_accepted,
        "test could not construct a btcec zero-S proof"
    );
}

#[test]
fn same_block_registration_replaces_terminal_deletion_orphan_node() {
    let path = temp_db_path("dpos-same-block-delete-reregister-graph-orphan");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator_key = SigningKey::from_slice(&[0x47_u8; 32]).unwrap();
    let validator: [u8; 20] = address_from_signing_key(&validator_key).into();
    let final_chain = new_final_chain_with_dpos(
        storage,
        vec![genesis_validator(validator, U256::from(10_000u64))],
        U256::zero(),
        U256::from(1_000u64),
        U256::from(30_000u64),
    );
    let mut snapshot = final_chain
        .dpos_snapshot_at_finalized_block(0.into())
        .unwrap();
    let head = snapshot
        .reward_reference_graph
        .read_validator_head(&validator)
        .unwrap();
    snapshot
        .reward_reference_graph
        .write_cursor(validator, validator, head)
        .unwrap();
    snapshot
        .reward_reference_graph
        .delete_cursor(&validator, &validator)
        .unwrap();
    snapshot.delegations.remove(&validator);
    snapshot.delegation_reward_cursors.remove(&validator);
    remove_delegator_validator(&mut snapshot.delegator_validators, validator, validator);
    snapshot
        .total_stakes
        .insert(validator, stored_amount(U256::zero()));
    snapshot
        .commission_rewards
        .insert(validator, stored_amount(U256::zero()));
    snapshot.vote_counts.insert(validator, 0);
    snapshot.total_vote_count = 0;

    remove_dpos_validator(&mut snapshot, validator, false).unwrap();
    let orphan_key = NodeKey {
        validator,
        block: head,
    };
    assert_eq!(
        snapshot
            .reward_reference_graph
            .load_node(&orphan_key)
            .unwrap()
            .count,
        1
    );

    let input = register_validator_input(
        validator,
        &register_validator_proof(&validator_key, validator, None),
        [0x47; 32],
        0,
        "registered again",
        "same block",
    );
    let mut registration = decode_dpos_register_validator(&input, validator).unwrap();
    registration.stake = u256_to_big_endian(U256::from(10_000u64));
    let outcome = final_chain
        .apply_dpos_registration(&mut snapshot, registration, head.into())
        .unwrap();

    assert_eq!(outcome.status_code, 1);
    assert_eq!(
        snapshot
            .reward_reference_graph
            .load_node(&orphan_key)
            .unwrap(),
        Node {
            reward_per_stake: DposRewardIndex::zero(),
            count: 2,
        }
    );
    assert_eq!(
        snapshot
            .reward_reference_graph
            .read_validator_head(&validator)
            .unwrap(),
        head
    );
    assert_eq!(
        snapshot
            .reward_reference_graph
            .read_cursor(&validator, &validator)
            .unwrap(),
        head
    );

    drop(final_chain);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn apply_dpos_mutation_transaction_registers_with_injected_transaction_value() {
    let path = temp_db_path("apply-dpos-mutation-register");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let final_chain = new_final_chain_with_dpos(
        storage.clone(),
        vec![],
        U256::from(1_000u64),
        U256::from(1_000u64),
        U256::from(30_000u64),
    );
    let validator_signing_key = SigningKey::from_slice(&[0xA1; 32]).unwrap();
    let validator = {
        let validator = address_from_signing_key(&validator_signing_key);
        let mut bytes = [0u8; 20];
        bytes.copy_from_slice(validator.as_bytes());
        bytes
    };
    let owner = [0xB1; 20];
    let proof = register_validator_proof(&validator_signing_key, validator, None);
    let registration_input =
        register_validator_input(validator, &proof, [0xC1; 32], 100, "validator", "endpoint");
    let mut registration_tx = match decode_dpos_transaction_for_execution(
        &registration_input,
        owner,
        1.into(),
        u64::MAX.into(),
        0.into(),
        u64::MAX.into(),
    ) {
        DposTransaction::Register(registration) => DposTransaction::Register(registration),
        _ => panic!("expected register DPoS transaction"),
    };
    let mut dpos_snapshot = sample_dpos_snapshot_with_undelegations();
    let mut accounts = HashMap::new();
    let request_value = rustaxa_types::FinalChainTransactionValue::from(U256::from(2_500u64));
    FinalChain::inject_dpos_transaction_value(&mut registration_tx, request_value);

    let outcome = final_chain
        .apply_dpos_mutation_transaction(
            1.into(),
            registration_tx,
            &mut dpos_snapshot,
            &mut accounts,
        )
        .unwrap();

    assert_eq!(outcome.status_code, 1);
    assert_eq!(
        u256_from_big_endian(
            &dpos_snapshot
                .total_stakes
                .get(&validator)
                .expect("new validator should be registered")
                .to_snapshot_bytes()
        ),
        U256::from(2_500u64)
    );
    assert_eq!(request_value.as_u256(), U256::from(2_500u64));
    assert!(!accounts.contains_key(&DPOS_CONTRACT_ADDRESS));

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
