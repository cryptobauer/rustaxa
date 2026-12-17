use super::*;

#[test]
fn context_retains_full_values_and_inherited_static_call_facts() {
    let (context, mut projection) = fixture();
    context.validate_binding([5; 32], &projection).unwrap();
    // Binding is numeric, without narrowing or rejecting leading zero bytes.
    projection.invocations[0].value.insert(0, 0);
    let mut normalized = context;
    normalized.projection_hash =
        concrete_state_bytes_digest(&encode_concrete_state_projection(&projection));
    normalized.validate_binding([5; 32], &projection).unwrap();
    normalized.invocations[0].request.value = FinalChainNativeValue::new(7_u8.into());
    assert!(
        normalized
            .validate_binding([5; 32], &projection)
            .unwrap_err()
            .to_string()
            .contains("FRAME_MISMATCH")
    );
}

#[test]
fn context_rejects_binding_context_and_account_integrity_mismatches() {
    let (context, projection) = fixture();
    assert!(
        context
            .validate_binding([6; 32], &projection)
            .unwrap_err()
            .to_string()
            .contains("REQUEST_MISMATCH")
    );
    let mut changed = projection.clone();
    changed.generation += 1;
    assert!(
        context
            .validate_binding([5; 32], &changed)
            .unwrap_err()
            .to_string()
            .contains("PROJECTION_MISMATCH")
    );
    for mutation in 0..8 {
        let mut invalid = context.clone();
        let entry = &mut invalid.invocations[0];
        let expected = match mutation {
            0 => {
                entry.request.id.sequence = 1;
                "FRAME_MISMATCH"
            }
            1 => {
                entry.request.period = 2_u64.into();
                "FRAME_MISMATCH"
            }
            2 => {
                entry.request.state_address = [0; 20];
                "ADDRESS_UNSUPPORTED"
            }
            3 => {
                entry.request.kind = FinalChainNativeCallKind::DelegateCall;
                "FRAME_MISMATCH"
            }
            4 => {
                entry.accounts.push(entry.accounts[0].clone());
                "DUPLICATE_ACCOUNT"
            }
            5 => {
                entry.accounts[0].1.exists = false;
                "ABSENT_ACCOUNT_NONZERO"
            }
            6 => {
                invalid.invocations.clear();
                "COUNT_MISMATCH"
            }
            _ => {
                invalid.invocations.push(invalid.invocations[0].clone());
                "COUNT_MISMATCH"
            }
        };
        assert!(
            invalid
                .validate_binding([5; 32], &projection)
                .unwrap_err()
                .to_string()
                .contains(expected)
        );
    }
}

#[test]
fn staticcall_requires_effective_static_mode_and_zero_value() {
    let (mut context, mut projection) = fixture();
    context.invocations[0].request.kind = FinalChainNativeCallKind::StaticCall;
    projection.invocations[0].call_type = 3;
    context.projection_hash =
        concrete_state_bytes_digest(&encode_concrete_state_projection(&projection));
    assert!(
        context
            .validate_binding([5; 32], &projection)
            .unwrap_err()
            .to_string()
            .contains("STATIC_MISMATCH")
    );
    context.invocations[0].request.value = FinalChainNativeValue::default();
    projection.invocations[0].value.clear();
    context.projection_hash =
        concrete_state_bytes_digest(&encode_concrete_state_projection(&projection));
    context.validate_binding([5; 32], &projection).unwrap();
    context.invocations[0].request.is_static = false;
    assert!(
        context
            .validate_binding([5; 32], &projection)
            .unwrap_err()
            .to_string()
            .contains("STATIC_MISMATCH")
    );
}

#[test]
fn native_failure_cannot_be_reclassified_as_parent_rollback() {
    let (mut context, mut projection) = fixture();
    projection.invocations[0].error = "Method is not payable".to_owned();
    projection.invocations[0].disposition =
        crate::concrete_state_projection::FINAL_CHAIN_CONCRETE_INVOCATION_PARENT_FRAME_REVERTED;
    context.projection_hash =
        concrete_state_bytes_digest(&encode_concrete_state_projection(&projection));
    assert!(
        context
            .validate_binding([5; 32], &projection)
            .unwrap_err()
            .to_string()
            .contains("DISPOSITION_MISMATCH")
    );
    projection.invocations[0].disposition =
        crate::concrete_state_projection::FINAL_CHAIN_CONCRETE_INVOCATION_OWN_FRAME_REVERTED;
    context.projection_hash =
        concrete_state_bytes_digest(&encode_concrete_state_projection(&projection));
    context.validate_binding([5; 32], &projection).unwrap();
}

#[test]
fn lifecycle_authority_rejects_changed_missing_duplicate_and_stale_claims() {
    let (context, _) = fixture();
    let authority = FinalChainLifecycleAuthority {
        request_id: [5; 32],
        state_api_epoch: 3,
        projection_hash: [9; 32],
        receipts: context.lifecycle.clone(),
    };
    let tx = [(0, [0; 32])];
    let check = |claims: &FinalChainNativeProjectionContext,
                 expected: &FinalChainLifecycleAuthority| {
        validate_lifecycle_authority(claims, expected, [5; 32], 3, [9; 32], &tx)
    };
    assert!(check(&context, &authority).is_ok());
    for change in 0..5 {
        let mut claims = context.clone();
        match change {
            0 => claims.lifecycle.clear(),
            1 => claims.lifecycle.push(claims.lifecycle[0].clone()),
            2 => claims.lifecycle[0].token += 1,
            3 => claims.lifecycle[0].events.swap(0, 1),
            _ => claims.lifecycle[0].events.pop().map(|_| ()).unwrap(),
        }
        assert!(check(&claims, &authority).is_err());
    }
    let mut stale = authority.clone();
    stale.state_api_epoch += 1;
    assert!(check(&context, &stale).is_err());
    assert!(
        validate_lifecycle_authority(&context, &authority, [5; 32], 3, [9; 32], &[(0, [1; 32])])
            .is_err()
    );
}

#[test]
fn delegated_native_frames_bind_the_code_address_and_inherited_context() {
    for (kind, code) in [
        (FinalChainNativeCallKind::CallCode, 1),
        (FinalChainNativeCallKind::DelegateCall, 2),
    ] {
        let (mut context, mut projection) = fixture();
        let request = &mut context.invocations[0].request;
        request.kind = kind;
        request.state_address = if code == 1 {
            request.caller
        } else {
            [0xab; 20]
        };
        projection.invocations[0].call_type = code;
        context.projection_hash =
            concrete_state_bytes_digest(&encode_concrete_state_projection(&projection));
        context.validate_binding([5; 32], &projection).unwrap();
        if code == 1 {
            context.invocations[0].request.state_address = [0xab; 20];
            assert!(context.validate_binding([5; 32], &projection).is_err());
        }
        context.invocations[0].request.depth = 0;
        projection.invocations[0].depth = 0;
        context.projection_hash =
            concrete_state_bytes_digest(&encode_concrete_state_projection(&projection));
        assert!(context.validate_binding([5; 32], &projection).is_err());
    }
}

#[test]
fn logical_lifecycle_identity_matches_each_effect() {
    use crate::concrete_state_projection::FinalChainConcreteTransactionEffect;

    let (mut context, mut projection) = fixture();
    projection.version = FinalChainConcreteProjectionVersion::LogicalEffects;
    let state = FinalChainConcreteState {
        period: 1,
        root: [3; 32],
    };
    projection
        .transaction_effects
        .push(FinalChainConcreteTransactionEffect {
            intermediate_state: state,
            ..Default::default()
        });
    context.projection_hash = concrete_projection_digest(
        projection.version,
        &encode_concrete_state_projection(&projection),
    );
    assert!(
        context
            .validate_binding(context.request_id, &projection)
            .is_err()
    );
    context.lifecycle[0].logical_state = Some(state);
    context
        .validate_binding(context.request_id, &projection)
        .unwrap();
    context.lifecycle[0].logical_state.as_mut().unwrap().root = [4; 32];
    let error = context
        .validate_binding(context.request_id, &projection)
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "FINAL_CHAIN_NATIVE_CONTEXT_LOGICAL_STATE_MISMATCH"
    );
}

#[test]
fn prepared_projection_binds_authority_and_context_to_the_same_bytes() {
    use crate::concrete_state_projection::{
        FINAL_CHAIN_CONCRETE_PROJECTION_VERSION, FinalChainConcreteIdentity,
        concrete_storage_catalog_hash,
    };

    let (mut context, _) = fixture();
    context.invocations.clear();
    context.lifecycle.clear();
    let state = |period, root| FinalChainConcreteState {
        period,
        root: [root; 32],
    };
    for version in [
        FinalChainConcreteProjectionVersion::TrieRoots,
        FinalChainConcreteProjectionVersion::LogicalEffects,
    ] {
        let projection = FinalChainConcreteStateProjection {
            version,
            identity: FinalChainConcreteIdentity {
                policy_version: FINAL_CHAIN_CONCRETE_PROJECTION_VERSION,
                database_id: [1; 32],
                chain_id: [2; 32],
            },
            prior_state: state(0, 3),
            post_transaction_state: state(1, 4),
            post_rewards_state: state(1, 5),
            catalog_hash: concrete_storage_catalog_hash(&[]),
            ..Default::default()
        };
        let bytes = encode_concrete_state_projection(&projection);
        let hash = concrete_projection_digest(version, &bytes);
        context.projection_hash = hash;
        let mut authority = FinalChainLifecycleAuthority {
            request_id: context.request_id,
            state_api_epoch: 3,
            projection_hash: hash,
            receipts: Vec::new(),
        };
        let check = |context: &FinalChainNativeProjectionContext,
                     authority: &FinalChainLifecycleAuthority| {
            PreparedProjection::new(&projection).validate(context, authority, [5; 32], 3, &[])
        };
        assert_eq!(check(&context, &authority).unwrap(), (bytes, hash));
        context.projection_hash[0] ^= 1;
        assert_eq!(
            check(&context, &authority).unwrap_err().to_string(),
            "FINAL_CHAIN_NATIVE_CONTEXT_PROJECTION_MISMATCH"
        );
        authority.projection_hash = context.projection_hash;
        assert_eq!(
            check(&context, &authority).unwrap_err().to_string(),
            "FINAL_CHAIN_NATIVE_AUTHORITY_BINDING_MISMATCH"
        );
    }
}

#[test]
fn prepared_projection_defers_codec_errors_until_before_authority_checks() {
    let (context, projection) = fixture();
    let prepared = PreparedProjection::new(&projection);
    assert!(std::ptr::eq(prepared.projection(), &projection));
    let authority = FinalChainLifecycleAuthority {
        request_id: [0; 32],
        state_api_epoch: 0,
        projection_hash: [0; 32],
        receipts: Vec::new(),
    };
    let expected = decode_concrete_state_projection(&encode_concrete_state_projection(&projection))
        .unwrap_err();
    let error = prepared
        .validate(&context, &authority, [5; 32], 3, &[])
        .unwrap_err();
    assert_eq!(error.to_string(), expected.to_string());
}
