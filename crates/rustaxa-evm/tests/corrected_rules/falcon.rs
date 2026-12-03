//! Bounded Falcon ABI decoding, gas and frame behavior.

use super::*;

pub(super) fn falcon_rows() -> Vec<serde_json::Value> {
    let corpus: serde_json::Value =
        serde_json::from_str(include_str!("../fixtures/falcon/local.json")).unwrap();
    corpus["falcon"].as_array().unwrap().clone()
}

fn falcon_invocation(input: Vec<u8>, supplied: u64, kind: NativeCallKind) -> StatelessInvocation {
    StatelessInvocation {
        id: StatelessInvocationId {
            transaction: 0_u32.into(),
            ordinal: 0,
        },
        period: block().period,
        depth: 0,
        kind,
        is_static: kind == NativeCallKind::StaticCall,
        caller: PARENT,
        contract: FALCON_VERIFY_ADDRESS,
        state_address: FALCON_VERIFY_ADDRESS,
        value: ExecutionValue::new(BigUint::from(7_u8)),
        input,
        supplied_gas: FinalChainGas::new(supplied),
    }
}

fn bounded_falcon(input: Vec<u8>) -> Vec<u8> {
    let quote = 1_465 + 6 * input.len().div_ceil(32) as u64;
    let result =
        PreparedFalconCall::prepare_bounded(falcon_invocation(input, quote, NativeCallKind::Call))
            .unwrap()
            .invoke()
            .unwrap();
    let NativeInvocationResult::Completed(outcome) = result else {
        panic!("funding")
    };
    assert_eq!(outcome.status, NativeStatus::Success);
    assert_eq!(outcome.gas_used.as_u64(), quote);
    assert!(outcome.account_mutations.is_empty());
    assert!(outcome.raw_mutations.is_empty());
    assert!(outcome.logs.is_empty());
    outcome.output
}

#[test]
fn bounded_falcon_uses_separate_corrected_expectations_and_the_same_quote() {
    let rows = falcon_rows();
    assert_eq!(rows.len(), 41);
    // Only these complete, bounded inputs contain retained valid crypto vectors.
    // The expected set follows the approved range policy, not the Go result field.
    let valid = [
        "historical-valid",
        "historical-valid-long-message",
        "reordered-fields",
        "unaligned-fields",
        "trailing-bytes",
    ];
    for row in rows {
        let name = row["name"].as_str().unwrap();
        let input = hex::decode(row["input"].as_str().unwrap()).unwrap();
        let quote = 1_465 + 6 * input.len().div_ceil(32) as u64;
        for kind in [
            NativeCallKind::Call,
            NativeCallKind::CallCode,
            NativeCallKind::DelegateCall,
            NativeCallKind::StaticCall,
        ] {
            for supplied in [quote - 1, quote, quote + 1] {
                let request = falcon_invocation(input.clone(), supplied, kind);
                let prepared = PreparedFalconCall::prepare_bounded(request.clone()).unwrap();
                assert_eq!(prepared.invocation(), &request);
                let gas_quote = prepared.quote();
                assert_eq!(gas_quote.required_gas.as_u64(), quote);
                let result = prepared.invoke().unwrap();
                result.validate(&request, gas_quote).unwrap();
                if supplied < quote {
                    assert_eq!(
                        result,
                        NativeInvocationResult::InsufficientGas {
                            required_gas: quote.into()
                        }
                    );
                    continue;
                }
                let NativeInvocationResult::Completed(outcome) = result else {
                    panic!("funded")
                };
                assert_eq!(outcome.gas_used.as_u64(), quote);
                if input.len() < 4 || input[..4] != [0xde, 0x8f, 0x50, 0xa1] {
                    let NativeStatus::ContractFailure(failure) = outcome.status else {
                        panic!("selector")
                    };
                    assert_eq!(
                        failure.error,
                        if input.len() < 4 {
                            "invalid input format"
                        } else {
                            "invalid method signature"
                        }
                    );
                    assert!(outcome.output.is_empty());
                } else {
                    assert_eq!(outcome.status, NativeStatus::Success, "{name}");
                    assert_eq!(
                        outcome.output,
                        word(u8::from(!valid.contains(&name))),
                        "{name}"
                    );
                }
                assert!(outcome.account_mutations.is_empty());
                assert!(outcome.raw_mutations.is_empty());
                assert!(outcome.logs.is_empty());
            }
        }
    }
}

fn abi_word_index(input: &[u8], index: usize) -> usize {
    u64::from_be_bytes(
        input[4 + index * 32 + 24..4 + (index + 1) * 32]
            .try_into()
            .unwrap(),
    ) as usize
}

#[test]
fn bounded_falcon_checks_each_full_width_field_without_declared_length_allocation() {
    let row = falcon_rows()
        .into_iter()
        .find(|row| row["name"] == "historical-valid")
        .unwrap();
    let valid = hex::decode(row["input"].as_str().unwrap()).unwrap();
    assert_eq!(bounded_falcon(valid.clone()), ZERO);
    for index in 0..3 {
        let offset = abi_word_index(&valid, index);
        for target in [4 + 32 * index, 4 + offset] {
            for length in [
                [255; 32],
                integer_word(i64::MAX as u64),
                integer_word(1_u64 << 63),
                ZERO,
            ] {
                let mut input = valid.clone();
                input[target..target + 32].copy_from_slice(&length);
                assert_eq!(bounded_falcon(input), word(1));
            }
            let mut input = valid.clone();
            input[target] = 1;
            assert_eq!(bounded_falcon(input), word(1));
        }
        let length = u64::from_be_bytes(valid[4 + offset + 24..4 + offset + 32].try_into().unwrap())
            as usize;
        assert_eq!(
            bounded_falcon(valid[..4 + offset + 32 + length - 1].to_vec()),
            word(1)
        );
    }
    let offset = abi_word_index(&valid, 2);
    let length =
        u64::from_be_bytes(valid[4 + offset + 24..4 + offset + 32].try_into().unwrap()) as usize;
    assert_eq!(
        bounded_falcon(valid[..4 + offset + 32 + length].to_vec()),
        ZERO
    );
    let mut request = falcon_invocation(valid, 100_000, NativeCallKind::Call);
    request.contract[0] = 1;
    assert!(matches!(
        PreparedFalconCall::prepare_bounded(request),
        Err(NativePortError::Domain(_))
    ));
}

pub(super) struct FalconPrecompile;
impl NativeAddressClassifier for FalconPrecompile {
    fn is_native_address(&self, _: FinalChainBlockNumber, address: [u8; 20]) -> bool {
        address == FALCON_VERIFY_ADDRESS
    }
}

fn falcon_frame(input: &[u8], opcode: u8, supplied: u32, revert: bool) -> Vec<u8> {
    let mut code = vec![0x61];
    code.extend((input.len() as u16).to_be_bytes());
    code.extend([0x61, 0, 0, 0x60, 0, 0x39]);
    code.extend([0x60, 32, 0x60, 0, 0x61]);
    code.extend((input.len() as u16).to_be_bytes());
    code.extend([0x60, 0]);
    if opcode == 0xf1 || opcode == 0xf2 {
        code.extend([0x60, 7]);
    }
    code.push(0x73);
    code.extend(FALCON_VERIFY_ADDRESS);
    // CALL and CALLCODE add the existing 2300 value stipend to the operand.
    let operand = supplied
        - if opcode == 0xf1 || opcode == 0xf2 {
            2_300
        } else {
            0
        };
    code.push(0x62);
    code.extend(&operand.to_be_bytes()[1..]);
    code.extend([
        opcode,
        0x50,
        0x60,
        32,
        0x60,
        0,
        if revert { 0xfd } else { 0xf3 },
    ]);
    let offset = code.len() as u16;
    code[4..6].copy_from_slice(&offset.to_be_bytes());
    code.extend(input);
    code
}

#[test]
fn bounded_falcon_frames_keep_value_for_invalid_success_and_revert_it_on_parent_failure() {
    // The wrapped field must become a normal invalid result through the driver.
    // Trailing bytes raise the quote above the existing value stipend.
    let row = falcon_rows()
        .into_iter()
        .find(|row| row["name"] == "wrapped-message-length-panic")
        .unwrap();
    let mut input = hex::decode(row["input"].as_str().unwrap()).unwrap();
    input.resize(6_144, 0);
    let quote = 2_617;
    for opcode in [0xf1, 0xf2, 0xf4, 0xfa] {
        for revert in [false, true] {
            for supplied in [quote - 1, quote, quote + 1] {
                let mut reader = Reader::funded();
                reader.add_code(PARENT, falcon_frame(&input, opcode, supplied, revert));
                reader.accounts.get_mut(&PARENT).unwrap().balance =
                    ConcreteAccountBalance::new(BigUint::from(10_u8));
                let mut journal = ExecutionJournal::new_with_correction_stage(
                    reader,
                    CorrectionStage::BoundedFalconAbi,
                );
                let mut sequence = PeriodConsensusSequence::new(block().period);
                let result = execute_top_level_call_with_native(
                    &mut journal,
                    &NoExternal,
                    &FalconPrecompile,
                    &NoExternal,
                    &mut UnusedPort,
                    &mut sequence,
                    &block(),
                    &transaction(false),
                    RULES,
                    profile(CorrectionStage::BoundedFalconAbi, InstructionPhase::Cacti),
                )
                .unwrap();
                let TransactionExecutionResult::Executed(result) = result else {
                    panic!("admission")
                };
                assert_eq!(
                    result.status,
                    if revert {
                        CodeExecutionStatus::Failure(CodeExecutionError::Revert)
                    } else {
                        CodeExecutionStatus::Success
                    }
                );
                let funded = supplied >= quote;
                let mut expected = ZERO;
                if funded {
                    expected = word(1);
                } else {
                    expected.copy_from_slice(&input[..32]);
                }
                assert_eq!(result.output, expected);
                let transfer = if opcode == 0xf1 && funded && !revert {
                    7
                } else {
                    0
                };
                assert_eq!(
                    journal
                        .account(FALCON_VERIFY_ADDRESS)
                        .unwrap()
                        .balance
                        .value(),
                    &num_bigint::BigInt::from(transfer)
                );
                assert_eq!(
                    journal.account(PARENT).unwrap().balance.value(),
                    &num_bigint::BigInt::from(10 - transfer)
                );
                assert_eq!(sequence.next_sequence(), 0);
                assert!(result.logs.is_empty());
                assert!(journal.logs().is_empty());
            }
        }
    }
}

#[test]
fn bounded_falcon_preserves_phase_selection_and_prior_corrected_arithmetic() {
    for phase in [InstructionPhase::Californicum, InstructionPhase::Ficus] {
        let mut journal = ExecutionJournal::new_with_correction_stage(
            Reader::funded(),
            CorrectionStage::BoundedFalconAbi,
        );
        let mut tx = transaction(false);
        tx.receiver = Some(FALCON_VERIFY_ADDRESS);
        let result = execute_top_level_call_with_native(
            &mut journal,
            &NoExternal,
            &FalconPrecompile,
            &NoExternal,
            &mut UnusedPort,
            &mut PeriodConsensusSequence::new(block().period),
            &block(),
            &tx,
            RULES,
            profile(CorrectionStage::BoundedFalconAbi, phase),
        );
        assert!(
            matches!(result,Err(ExecutionDriverError::NativeCallUnavailable {address}) if address==FALCON_VERIFY_ADDRESS)
        );
    }
    let mut reader = Reader::funded();
    reader.add_code(PARENT, return_data_copy([255; 32], ZERO, integer_word(1)));
    let mut journal =
        ExecutionJournal::new_with_correction_stage(reader, CorrectionStage::BoundedFalconAbi);
    assert_eq!(
        execute(&mut journal, &transaction(false), InstructionPhase::Cacti).status,
        CodeExecutionStatus::Failure(CodeExecutionError::GasUintOverflow)
    );
}
