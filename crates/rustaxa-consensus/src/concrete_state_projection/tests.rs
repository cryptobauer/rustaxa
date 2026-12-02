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
