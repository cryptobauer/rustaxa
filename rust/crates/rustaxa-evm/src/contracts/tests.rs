use num_bigint::BigInt;

use super::*;

fn gas(value: u64) -> FinalChainGas {
    FinalChainGas::new(value)
}

fn native_invocation(supplied_gas: u64) -> NativeInvocation {
    NativeInvocation {
        id: NativeInvocationId {
            transaction: FinalChainTransactionPosition::from(0_u32),
            sequence: 0,
        },
        period: FinalChainBlockNumber::new(1),
        depth: 1,
        kind: NativeCallKind::Call,
        is_static: false,
        caller: [0xaa; 20],
        contract: [0xfe; 20],
        state_address: [0xfe; 20],
        value: ExecutionValue::default(),
        input: Vec::new(),
        supplied_gas: gas(supplied_gas),
    }
}

#[test]
fn opcode_projection_retains_the_low_256_bits_of_wide_values() {
    let bytes: [u8; 64] = std::array::from_fn(|index| index as u8);
    let wide = BigUint::from_bytes_be(&bytes);
    let gas_price = ExecutionGasPrice::new(wide.clone());
    let value = ExecutionValue::new(wide.clone());
    let balance = ExecutionBalance::new(BigInt::from(wide.clone()));
    let expected: [u8; 32] = bytes[32..].try_into().unwrap();
    assert_eq!(gas_price.low_word(), expected);
    assert_eq!(value.low_word(), expected);
    assert_eq!(balance.low_word(), expected);
    assert_eq!(balance.try_to_persisted().unwrap().value(), &wide);
}

#[test]
fn negative_zero_sender_intermediate_projects_but_cannot_be_persisted_unsigned() {
    let balance = ExecutionBalance::new(BigInt::from(-1));
    assert_eq!(balance.low_word(), [0xff; 32]);
    assert_eq!(
        balance.try_to_persisted(),
        Err(BalanceConversionError::Negative)
    );
}

#[test]
fn native_result_validation_separates_gas_admission_from_execution() {
    let quote = NativeGasQuote {
        invocation: native_invocation(20_000).id,
        required_gas: gas(20_000),
    };
    let insufficient = NativeInvocationResult::InsufficientGas {
        required_gas: gas(20_000),
    };
    assert!(
        insufficient
            .validate(&native_invocation(19_999), quote)
            .is_ok()
    );
    assert_eq!(
        insufficient.validate(&native_invocation(20_000), quote),
        Err(NativeResultValidationError::AdmissionMismatch)
    );

    let completed = NativeInvocationResult::Completed(NativeOutcome {
        status: NativeStatus::ContractFailure(NativeContractFailure {
            error: "execution reverted".to_owned(),
        }),
        gas_used: gas(20_000),
        output: Vec::new(),
        account_mutations: Vec::new(),
        raw_mutations: Vec::new(),
        logs: Vec::new(),
        diagnostic: None,
    });
    assert!(
        completed
            .validate(&native_invocation(20_000), quote)
            .is_ok()
    );
    assert_eq!(
        completed.validate(&native_invocation(19_999), quote),
        Err(NativeResultValidationError::AdmissionMismatch)
    );

    let wrong_quote = NativeGasQuote {
        invocation: NativeInvocationId {
            transaction: FinalChainTransactionPosition::from(0_u32),
            sequence: 1,
        },
        required_gas: gas(20_000),
    };
    assert_eq!(
        completed.validate(&native_invocation(20_000), wrong_quote),
        Err(NativeResultValidationError::InvocationMismatch)
    );
}

#[test]
fn native_raw_put_rejects_reference_deletion_encoding() {
    assert_eq!(NativeRawValue::new(Vec::new()), Err(NativeRawValueError));
    assert_eq!(
        NativeRawValue::new(vec![0_u8])
            .expect("nonempty zero bytes are a value")
            .as_bytes(),
        &[0_u8]
    );
}
