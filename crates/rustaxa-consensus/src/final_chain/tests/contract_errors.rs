use super::*;

#[test]
fn stored_dpos_amount_validates_and_preserves_persisted_provenance() {
    for valid in [
        Vec::new(),
        vec![1],
        vec![0xff; 31],
        vec![0; 32],
        [vec![0; 31], vec![1]].concat(),
        vec![0xff; 32],
    ] {
        assert_eq!(
            StoredDposTokenAmount::from_snapshot_bytes(&valid, "test")
                .unwrap()
                .to_snapshot_bytes(),
            valid
        );
    }
    for (invalid, code) in [
        (vec![0], "FINAL_CHAIN_DPOS_STORED_AMOUNT_SHORT_LEADING_ZERO"),
        (
            vec![0, 1],
            "FINAL_CHAIN_DPOS_STORED_AMOUNT_SHORT_LEADING_ZERO",
        ),
        (vec![1; 33], "FINAL_CHAIN_DPOS_STORED_AMOUNT_EXCEEDS_U256"),
    ] {
        assert!(
            StoredDposTokenAmount::from_snapshot_bytes(&invalid, "test")
                .unwrap_err()
                .to_string()
                .contains(code)
        );
    }
}

#[test]
fn dpos_contract_errors_render_exact_legacy_messages() {
    let cases = [
        (
            DposContractError::NonExistentValidator,
            "Validator does not exist",
        ),
        (
            DposContractError::NonExistentDelegation,
            "Delegation does not exist",
        ),
        (
            DposContractError::ExistentUndelegation,
            "Undelegation already exist",
        ),
        (
            DposContractError::NonExistentUndelegation,
            "Undelegation does not exist",
        ),
        (
            DposContractError::LockedUndelegation,
            "Undelegation is not yet ready to be withdrawn",
        ),
        (
            DposContractError::ExistentValidator,
            "Validator already exist",
        ),
        (
            DposContractError::SameValidator,
            "From and to validators are the same",
        ),
        (
            DposContractError::InvalidRedelegation,
            "Redelegation has to be more than 0",
        ),
        (
            DposContractError::ValidatorsMaxStakeExceeded,
            "Validator's max stake exceeded",
        ),
        (
            DposContractError::InsufficientDelegation,
            "Insufficient delegation",
        ),
        (
            DposContractError::WrongProof,
            "Wrong proof, validator address could not be recovered",
        ),
        (
            DposContractError::WrongOwnerAcc,
            "This account is not owner of specified validator",
        ),
        (
            DposContractError::WrongVrfKey,
            "Wrong vrf key specified in validator arguments",
        ),
        (
            DposContractError::ForbiddenCommissionChange,
            "Forbidden commission change",
        ),
        (
            DposContractError::CommissionOverflow,
            "Commission is bigger than maximum value",
        ),
        (
            DposContractError::MaxEndpointLengthExceeded,
            "Max endpoint length exceeded",
        ),
        (
            DposContractError::MaxDescriptionLengthExceeded,
            "Max description length exceeded",
        ),
        (
            DposContractError::MethodNotSupported,
            "Method not supported",
        ),
        (
            DposContractError::LegacyMessage("recovery failed".to_owned()),
            "recovery failed",
        ),
    ];

    for (error, expected) in cases {
        assert_eq!(error.legacy_message(), expected);
    }

    let validator = [0xab; 20];
    assert_eq!(
        DposContractError::ClaimAllValidator {
            source: Box::new(DposContractError::NonExistentDelegation),
            validator,
        }
        .legacy_message(),
        "Delegation does not exist -> validator: 0xabababababababababababababababababababab"
    );
}

#[test]
fn dpos_apply_outcome_keeps_error_separate_from_status_logs_and_return_bytes() {
    let log = ReceiptLog {
        address: [0x11; 20],
        topics: vec![[0x22; 32]],
        data: vec![0x33],
    };
    let success = DposApplyOutcome::success_with(vec![log.clone()], vec![0x44]);
    assert_eq!(success.status_code, 1);
    assert_eq!(success.logs, vec![log]);
    assert_eq!(success.code_retval, vec![0x44]);
    assert_eq!(success.contract_error, None);

    let untyped = DposApplyOutcome::contract_failure();
    assert_eq!(untyped.status_code, 0);
    assert!(untyped.logs.is_empty());
    assert!(untyped.code_retval.is_empty());
    assert_eq!(untyped.contract_error, None);

    let typed =
        DposApplyOutcome::mutation_contract_failure(DposContractError::NonExistentValidator);
    assert_eq!(typed.status_code, 0);
    assert!(typed.logs.is_empty());
    assert!(typed.code_retval.is_empty());
    assert_eq!(
        typed.contract_error,
        Some(DposContractError::NonExistentValidator)
    );
}

#[test]
fn dpos_dispatch_types_only_named_method_not_supported_failures() {
    let owner = [0x72; 20];
    assert!(matches!(
        decode_dpos_transaction_for_execution(
            &[],
            owner,
            0.into(),
            u64::MAX.into(),
            10.into(),
            10.into()
        ),
        DposTransaction::UnrecognizedInput
    ));
    assert!(matches!(
        decode_dpos_transaction_for_execution(
            &[0xde, 0xad, 0xbe, 0xef],
            owner,
            0.into(),
            u64::MAX.into(),
            10u64.into(),
            10u64.into(),
        ),
        DposTransaction::UnrecognizedInput
    ));
    assert!(matches!(
        decode_dpos_transaction_for_execution(
            &DPOS_UNDELEGATE_V2_SELECTOR,
            owner,
            0.into(),
            u64::MAX.into(),
            10u64.into(),
            10u64.into(),
        ),
        DposTransaction::MethodNotSupported
    ));
    assert!(matches!(
        decode_dpos_transaction_for_execution(
            &DPOS_CLAIM_ALL_REWARDS_BATCH_SELECTOR,
            owner,
            10.into(),
            10.into(),
            10.into(),
            10.into(),
        ),
        DposTransaction::UnrecognizedInput
    ));

    let unrecognized = DposApplyOutcome::contract_failure();
    let gated = DposApplyOutcome::mutation_contract_failure(DposContractError::MethodNotSupported);
    assert_eq!(unrecognized.contract_error, None);
    assert_eq!(
        gated.contract_error,
        Some(DposContractError::MethodNotSupported)
    );
}
