use super::*;

fn ordering_projection() -> FinalChainConcreteStateProjection {
    let state = |period, root| FinalChainConcreteState {
        period,
        root: [root; 32],
    };
    let invocation = |transaction_index, sequence| FinalChainConcreteInvocation {
        transaction_index,
        sequence,
        contract: crate::final_chain::DPOS_CONTRACT_ADDRESS,
        ..Default::default()
    };
    let effects = vec![
        FinalChainConcreteTransactionEffect {
            index: 0,
            transaction_rlp: vec![1],
            execution_result_rlp: vec![2],
            intermediate_state: state(2, 4),
            invocations: vec![invocation(0, 0)],
            ..Default::default()
        },
        FinalChainConcreteTransactionEffect {
            index: 1,
            transaction_rlp: vec![3],
            execution_result_rlp: vec![4],
            intermediate_state: state(2, 5),
            invocations: Vec::new(),
            ..Default::default()
        },
        FinalChainConcreteTransactionEffect {
            index: 2,
            transaction_rlp: vec![5],
            execution_result_rlp: vec![6],
            intermediate_state: state(2, 6),
            invocations: vec![invocation(2, 1)],
            ..Default::default()
        },
    ];
    FinalChainConcreteStateProjection {
        identity: FinalChainConcreteIdentity {
            policy_version: FINAL_CHAIN_CONCRETE_PROJECTION_VERSION,
            database_id: [1; 32],
            chain_id: [2; 32],
        },
        prior_state: state(1, 3),
        post_transaction_state: state(2, 7),
        post_rewards_state: state(2, 8),
        transaction_effects: effects.clone(),
        invocations: effects
            .into_iter()
            .flat_map(|effect| effect.invocations)
            .collect(),
        catalog_hash: concrete_storage_catalog_hash(&[]),
        ..Default::default()
    }
}

#[test]
fn concrete_invocation_ordering_binds_effect_and_global_sequence() {
    let projection = ordering_projection();
    let encoded = encode_concrete_state_projection(&projection);
    assert_eq!(
        decode_concrete_state_projection(&encoded).unwrap(),
        projection
    );
    let mut wrong_effect = projection.clone();
    wrong_effect.transaction_effects[0].invocations[0].transaction_index = 1;
    wrong_effect.invocations[0].transaction_index = 1;
    let error = decode_concrete_state_projection(&encode_concrete_state_projection(&wrong_effect))
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("transaction index does not match containing effect")
    );
    for sequence in [1, 2] {
        let mut invalid = projection.clone();
        invalid.transaction_effects[0].invocations[0].sequence = sequence;
        invalid.invocations[0].sequence = sequence;
        assert!(
            decode_concrete_state_projection(&encode_concrete_state_projection(&invalid)).is_err()
        );
    }
    let mut reset = projection.clone();
    reset.transaction_effects[2].invocations[0].sequence = 0;
    reset.invocations[1].sequence = 0;
    assert!(decode_concrete_state_projection(&encode_concrete_state_projection(&reset)).is_err());
}

#[test]
fn v1_decodes_transaction_payload_fields_before_account_rows() {
    let encoded = encode_concrete_state_projection(&ordering_projection());
    let projection = Rlp::new(&encoded);
    let effects = projection.at(7).unwrap();
    let first = effects.at(0).unwrap();
    let with_malformed_fields = |payload_field| {
        let mut out = RlpStream::new_list(13);
        for field in projection.iter().take(7) {
            out.append_raw(field.as_raw(), 1);
        }
        out.begin_list(effects.item_count().unwrap()).begin_list(7);
        for (index, field) in first.iter().enumerate() {
            if Some(index) == payload_field {
                out.begin_list(0);
            } else if index == 4 {
                out.begin_list(1).begin_list(0);
            } else {
                out.append_raw(field.as_raw(), 1);
            }
        }
        for effect in effects.iter().skip(1) {
            out.append_raw(effect.as_raw(), 1);
        }
        for field in projection.iter().skip(8) {
            out.append_raw(field.as_raw(), 1);
        }
        out.out()
    };

    let account_error = decode_concrete_state_projection(&with_malformed_fields(None)).unwrap_err();
    assert_eq!(
        account_error.to_string(),
        "concrete account projection must contain two fields"
    );
    for field in [1, 2] {
        let error =
            decode_concrete_state_projection(&with_malformed_fields(Some(field))).unwrap_err();
        assert_eq!(
            error.downcast_ref::<rlp::DecoderError>(),
            Some(&rlp::DecoderError::RlpExpectedToBeData)
        );
    }
}

#[test]
fn concrete_pair_rejects_unrelated_committed_descriptor() {
    let identity = FinalChainConcreteIdentity {
        policy_version: FINAL_CHAIN_CONCRETE_PROJECTION_VERSION,
        database_id: [1; 32],
        chain_id: [2; 32],
    };
    let prior = FinalChainConcreteState {
        period: 4,
        root: [3; 32],
    };
    let post_transaction = FinalChainConcreteState {
        period: 5,
        root: [4; 32],
    };
    let post_rewards = FinalChainConcreteState {
        period: 5,
        root: [5; 32],
    };
    let catalog_hash = concrete_storage_catalog_hash(&[]);
    let projection = FinalChainConcreteStateProjection {
        identity,
        generation: 7,
        plan_hash: [6; 32],
        prior_state: prior,
        post_transaction_state: post_transaction,
        post_rewards_state: post_rewards,
        catalog_hash,
        ..Default::default()
    };
    let projection_rlp = encode_concrete_state_projection(&projection);
    let provenance = FinalChainConcreteStateProvenance {
        identity,
        generation: 7,
        plan_hash: [6; 32],
        committed_state: FinalChainConcreteState {
            period: 5,
            root: [0xff; 32],
        },
        transactions_hash: [7; 32],
        rewards_hash: [8; 32],
        projection_hash: concrete_state_bytes_digest(&projection_rlp),
        catalog_hash,
    };
    let error = validate_concrete_state_pair(
        &projection_rlp,
        &encode_concrete_state_provenance(&provenance),
        [6; 32],
        5,
        [3; 32],
        [4; 32],
        [5; 32],
        [7; 32],
        [8; 32],
    )
    .unwrap_err();
    assert!(error.to_string().contains("committed state mismatch"));
}

#[test]
fn logical_projection_binds_predecessor_and_final_roots() {
    let mut projection = ordering_projection();
    let request_digest = [11; 32];
    projection.plan_hash = projection.version.plan_hash(request_digest);
    assert_eq!(projection.plan_hash, request_digest);
    let legacy = encode_concrete_state_projection(&projection);
    assert_eq!(Rlp::new(&legacy).val_at::<u64>(0).unwrap(), 1);
    assert_eq!(
        concrete_projection_digest(projection.version, &legacy),
        concrete_state_bytes_digest(&legacy)
    );

    projection.version = FinalChainConcreteProjectionVersion::LogicalEffects;
    projection.plan_hash = projection.version.plan_hash(request_digest);
    assert_ne!(projection.plan_hash, request_digest);
    for effect in &mut projection.transaction_effects {
        effect.intermediate_state.root = projection.prior_state.root;
    }
    let mut physical = RlpStream::new_list(5);
    physical
        .append(&1_u8)
        .append(&2_u8)
        .append(&[3_u8; 32].as_slice())
        .append_empty_data()
        .append(&0_u8);
    let physical = physical.out().to_vec();
    let logical = encode_logical_transaction_account(&physical).unwrap();
    projection.transaction_effects[0].accounts = vec![FinalChainConcreteAccountProjection {
        address: [1; 20],
        raw_account_rlp: logical.clone(),
    }];
    projection.accounts = vec![FinalChainConcreteAccountProjection {
        address: [1; 20],
        raw_account_rlp: physical.clone(),
    }];

    let encoded = encode_concrete_state_projection(&projection);
    assert_eq!(Rlp::new(&encoded).val_at::<u64>(0).unwrap(), 2);
    assert_eq!(
        decode_concrete_state_projection(&encoded).unwrap(),
        projection
    );
    let hash = concrete_projection_digest(projection.version, &encoded);
    assert_ne!(hash, concrete_state_bytes_digest(&encoded));

    let mut provenance = FinalChainConcreteStateProvenance {
        identity: projection.identity,
        generation: projection.generation,
        plan_hash: projection.plan_hash,
        committed_state: projection.post_rewards_state,
        transactions_hash: [9; 32],
        rewards_hash: [10; 32],
        projection_hash: hash,
        catalog_hash: projection.catalog_hash,
    };
    let validate = |provenance: &FinalChainConcreteStateProvenance, transaction_root| {
        validate_concrete_state_pair(
            &encoded,
            &encode_concrete_state_provenance(provenance),
            projection.plan_hash,
            2,
            projection.prior_state.root,
            transaction_root,
            projection.post_rewards_state.root,
            provenance.transactions_hash,
            provenance.rewards_hash,
        )
    };
    assert!(validate(&provenance, projection.post_transaction_state.root).is_ok());
    assert!(validate(&provenance, projection.prior_state.root).is_err());
    provenance.projection_hash = concrete_state_bytes_digest(&encoded);
    assert!(validate(&provenance, projection.post_transaction_state.root).is_err());

    projection.transaction_effects[0].accounts[0].raw_account_rlp = physical;
    assert!(
        decode_concrete_state_projection(&encode_concrete_state_projection(&projection)).is_err()
    );
    projection.transaction_effects[0].accounts[0].raw_account_rlp = logical;
    projection.transaction_effects[0].intermediate_state.root =
        projection.post_transaction_state.root;
    assert!(
        decode_concrete_state_projection(&encode_concrete_state_projection(&projection)).is_err()
    );
}

#[test]
fn logical_account_keeps_empty_roots_and_checks_later_fields() {
    for size in [0, 1, 18, 19, 32, 55, 56, 128] {
        let mut stream = RlpStream::new_list(5);
        stream
            .append(&1u8)
            .append(&vec![2u8; size])
            .append_empty_data()
            .append(&[4u8; 32].as_slice())
            .append(&1u8);
        let bytes = stream.out();
        assert_eq!(
            encode_logical_transaction_account(&bytes).unwrap(),
            bytes.as_ref()
        );
    }
    for bad in [
        &[0xc5, 1, 2, 0x80, 0x80, 0xc0][..],
        &[0xc5, 1, 2, 0x80, 0x80, 0x80, 0x80],
    ] {
        assert!(encode_logical_transaction_account(bad).is_err());
    }
}
