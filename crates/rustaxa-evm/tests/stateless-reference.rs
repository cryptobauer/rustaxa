//! Gas and output bytes of the four original stateless primitives.

use num_bigint::BigUint;
use rustaxa_evm::{
    contracts::{
        ExecutionValue, NativeCallKind, NativeInvocationResult, StatelessInvocation,
        StatelessInvocationId,
    },
    stateless::{OriginalStatelessPrecompile, PreparedStatelessCall},
};
use serde_json::Value;

fn invocation(row: &Value, gas: u64, kind: NativeCallKind) -> StatelessInvocation {
    let mut address = [0; 20];
    address[19] = row["address"].as_u64().unwrap().try_into().unwrap();
    StatelessInvocation {
        id: StatelessInvocationId {
            transaction: 3_u32.into(),
            ordinal: 7,
        },
        period: 25_706_949_u64.into(),
        depth: 2,
        kind,
        is_static: true,
        caller: [0x11; 20],
        contract: address,
        state_address: [0x22; 20],
        value: ExecutionValue::new((BigUint::from(1_u8) << 260_usize) + BigUint::from(7_u8)),
        input: hex::decode(row["input"].as_str().unwrap()).unwrap(),
        supplied_gas: gas.into(),
    }
}

#[test]
fn primitive_selection_does_not_infer_the_full_native_registry() {
    for number in [0, 5, 9, 0xfe] {
        let mut address = [0; 20];
        address[19] = number;
        assert_eq!(OriginalStatelessPrecompile::at_address(address), None);
    }
    let mut lookalike = [0; 20];
    lookalike[0] = 1;
    lookalike[19] = 1;
    assert_eq!(OriginalStatelessPrecompile::at_address(lookalike), None);
    let mut request = invocation(
        &serde_json::json!({"address": 5, "input": ""}),
        10_000,
        NativeCallKind::Call,
    );
    assert!(PreparedStatelessCall::prepare(request.clone()).is_err());
    request.contract = lookalike;
    assert!(PreparedStatelessCall::prepare(request).is_err());
}

#[test]
fn funded_original_precompiles_return_canonical_bytes() {
    // ValidKey in the pinned Go ecRecover.json has a high-S signature.
    let signature = concat!(
        "18c547e4f7b0f325ad1e56f57e26c745b09a3e503d86e00e5255ff7f715d3d1c",
        "000000000000000000000000000000000000000000000000000000000000001c",
        "73b1693892219d736caba55bdb67216e485557ea6b6af75f37096c9aa6a5a75f",
        "eeb940b1d03b21e36b0e47e79769f095fe2ab855bd91e3a38756b7d75a9c4549",
    );
    for (address, gas, input, output) in [
        (
            1,
            3_000,
            signature,
            "000000000000000000000000a94f5374fce5edbc8e2a8697c15331677e6ebf0b",
        ),
        (1, 3_000, "616263", ""),
        (
            2,
            72,
            "616263",
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        ),
        (
            3,
            720,
            "616263",
            "0000000000000000000000008eb208f7e05d987a9b044a8e98c6b087f15a0bfc",
        ),
        (4, 18, "616263", "616263"),
    ] {
        let row = serde_json::json!({"address": address, "input": input});
        let call =
            PreparedStatelessCall::prepare(invocation(&row, gas, NativeCallKind::Call)).unwrap();
        assert_eq!(call.quote().required_gas.as_u64(), gas);
        let NativeInvocationResult::Completed(outcome) = call.invoke().unwrap() else {
            panic!("expected a funded call to address {address}");
        };
        assert_eq!(
            outcome.output,
            hex::decode(output).unwrap(),
            "address {address}"
        );
    }
}
