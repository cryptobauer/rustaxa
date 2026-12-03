//! Corrected return-data copy bounds and failure behavior.

use super::*;

#[test]
fn corrected_copy_bounds_gas_order_and_fault_traces_follow_the_approved_model() {
    use CodeExecutionError as E;
    use revm::interpreter::InstructionResult as I;
    // Expected opcode costs: base3 + 3*ceil(length/32) + memory expansion.
    // Failed gas admission changes no gas; a later memory failure keeps copy cost.
    let cases = [
        (
            "wrap256",
            [255; 32],
            ZERO,
            integer_word(1),
            500_000,
            Some(E::GasUintOverflow),
            I::InvalidOperandOOG,
            0,
            0,
        ),
        (
            "above64",
            integer_word(u64::MAX),
            ZERO,
            integer_word(1),
            500_000,
            Some(E::GasUintOverflow),
            I::InvalidOperandOOG,
            0,
            0,
        ),
        (
            "round64",
            integer_word(u64::MAX - 1),
            ZERO,
            integer_word(1),
            500_000,
            Some(E::GasUintOverflow),
            I::InvalidOperandOOG,
            0,
            0,
        ),
        (
            "ceiling",
            integer_word(0x00ff_ffff_ffe0),
            ZERO,
            integer_word(1),
            500_000,
            Some(E::OutOfGas),
            I::OutOfGas,
            0,
            0,
        ),
        (
            "zero-wide-destination",
            [255; 32],
            ZERO,
            ZERO,
            500_000,
            None,
            I::Stop,
            3,
            0,
        ),
        (
            "zero-source-beyond-end",
            ZERO,
            integer_word(1),
            ZERO,
            500_000,
            Some(E::ReturnDataOutOfBounds),
            I::OutOfOffset,
            3,
            0,
        ),
        (
            "source256",
            ZERO,
            [255; 32],
            integer_word(1),
            500_000,
            Some(E::ReturnDataOutOfBounds),
            I::OutOfOffset,
            9,
            32,
        ),
        (
            "source64-overflow",
            ZERO,
            integer_word(u64::MAX),
            integer_word(1),
            500_000,
            Some(E::ReturnDataOutOfBounds),
            I::OutOfOffset,
            9,
            32,
        ),
        (
            "base-unfunded-before-source",
            ZERO,
            integer_word(1),
            ZERO,
            21_011,
            Some(E::OutOfGas),
            I::OutOfGas,
            0,
            0,
        ),
        (
            "memory-unfunded-before-source",
            ZERO,
            integer_word(1),
            integer_word(1),
            21_017,
            Some(E::OutOfGas),
            I::MemoryOOG,
            6,
            0,
        ),
        (
            "funded-before-source",
            ZERO,
            integer_word(1),
            integer_word(1),
            21_018,
            Some(E::ReturnDataOutOfBounds),
            I::OutOfOffset,
            9,
            32,
        ),
        (
            "two-memory-words",
            integer_word(31),
            ZERO,
            integer_word(2),
            500_000,
            Some(E::ReturnDataOutOfBounds),
            I::OutOfOffset,
            12,
            64,
        ),
    ];
    for (name, destination, source, length, gas, error, fault, cost, memory_len) in cases {
        let mut reader = Reader::funded();
        reader.add_code(PARENT, return_data_copy(destination, source, length));
        let mut plain = ExecutionJournal::new_with_correction_stage(
            reader.clone(),
            CorrectionStage::CheckedReturnDataCopy,
        );
        let mut traced = ExecutionJournal::new_with_correction_stage(
            reader,
            CorrectionStage::CheckedReturnDataCopy,
        );
        let mut tx = transaction(false);
        tx.gas_limit = FinalChainGas::new(gas);
        let result = execute(&mut plain, &tx, InstructionPhase::Cacti);
        let mut observer = TraceCollector::default();
        let actual = execute_top_level_call_with_trace(
            &mut traced,
            &NoExternal,
            &NoExternal,
            &block(),
            &tx,
            RULES,
            profile(
                CorrectionStage::CheckedReturnDataCopy,
                InstructionPhase::Cacti,
            ),
            &mut observer,
        )
        .unwrap();
        assert_eq!(
            actual,
            TransactionExecutionResult::Executed(result.clone()),
            "{name}"
        );
        assert_eq!(
            result.status,
            error
                .clone()
                .map_or(CodeExecutionStatus::Success, CodeExecutionStatus::Failure),
            "{name}"
        );
        assert_eq!(
            result.gas_used.as_u64(),
            if error.is_some() {
                gas
            } else {
                21_000 + 9 + cost
            },
            "{name}"
        );
        assert!(result.output.is_empty());
        let rows: Vec<_> = observer
            .events()
            .iter()
            .filter_map(|event| match event {
                TraceEvent::Opcode(row) if row.opcode == 0x3e => Some(row),
                _ => None,
            })
            .collect();
        assert_eq!(rows.len(), if error.is_some() { 2 } else { 1 }, "{name}");
        assert_eq!(rows[0].phase, TraceOpcodePhase::BeforeExecution);
        assert_eq!(rows[0].gas, gas - 21_009);
        assert_eq!(rows[0].gas_cost, cost, "{name}");
        assert_eq!(rows[0].memory, vec![0; memory_len]);
        if error.is_some() {
            assert_eq!(rows[1].phase, TraceOpcodePhase::Fault(fault));
            assert_eq!(rows[1].gas_cost, cost);
            assert!(rows[1].stack.is_empty());
            assert_eq!(rows[1].memory, vec![0; memory_len]);
        }
        assert_eq!(
            plain.settle_transaction().unwrap(),
            traced.settle_transaction().unwrap()
        );
    }
}

#[test]
fn corrected_copy_stack_underflow_has_a_defined_trace_before_gas_checks() {
    let mut reader = Reader::funded();
    reader.add_code(PARENT, vec![0x3e]);
    let mut journal =
        ExecutionJournal::new_with_correction_stage(reader, CorrectionStage::CheckedReturnDataCopy);
    let mut tx = transaction(false);
    tx.gas_limit = FinalChainGas::new(21_000);
    let mut observer = TraceCollector::default();
    let result = execute_top_level_call_with_trace(
        &mut journal,
        &NoExternal,
        &NoExternal,
        &block(),
        &tx,
        RULES,
        profile(
            CorrectionStage::CheckedReturnDataCopy,
            InstructionPhase::Cacti,
        ),
        &mut observer,
    )
    .unwrap();
    let TransactionExecutionResult::Executed(result) = result else {
        panic!("admission")
    };
    assert_eq!(
        result.status,
        CodeExecutionStatus::Failure(CodeExecutionError::StackUnderflow)
    );
    assert_eq!(result.gas_used.as_u64(), 21_000);
    let rows: Vec<_> = observer
        .events()
        .iter()
        .filter_map(|event| {
            if let TraceEvent::Opcode(row) = event {
                Some(row)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows[1].phase,
        TraceOpcodePhase::Fault(revm::interpreter::InstructionResult::StackUnderflow)
    );
    assert_eq!(rows[1].gas_cost, 0);
    assert!(rows[1].memory.is_empty());
}

#[test]
fn corrected_copy_nested_failure_rolls_back_and_parent_continues() {
    let mut parent = store(1, 0xb4);
    parent.extend(call(CHILD, 0xf4));
    parent.extend(load_return(0xb3));
    let mut child = store(3, 0xb4);
    child.extend([0x60, 9, 0x60, 1, 0x55]);
    child.extend(return_data_copy([255; 32], ZERO, integer_word(1)));
    let mut reader = Reader::funded();
    reader.add_code(PARENT, parent);
    reader.add_code(CHILD, child);
    let mut journal =
        ExecutionJournal::new_with_correction_stage(reader, CorrectionStage::CheckedReturnDataCopy);
    let result = execute(&mut journal, &transaction(false), InstructionPhase::Cacti);
    assert_eq!(result.status, CodeExecutionStatus::Success);
    assert_eq!(result.output, word(1));
    assert_eq!(journal.transient_storage(PARENT, slot_one()), word(1));
    assert_eq!(
        journal.ordinary_storage(PARENT, slot_one()).unwrap().1,
        BigUint::default()
    );
}

#[test]
fn corrected_copy_top_level_failure_settles_fees_and_allows_the_next_transaction() {
    let mut reader = Reader::funded();
    reader.add_code(PARENT, return_data_copy([255; 32], ZERO, integer_word(1)));
    let mut journal =
        ExecutionJournal::new_with_correction_stage(reader, CorrectionStage::CheckedReturnDataCopy);
    let result = execute(&mut journal, &transaction(false), InstructionPhase::Cacti);
    assert_eq!(
        result.status,
        CodeExecutionStatus::Failure(CodeExecutionError::GasUintOverflow)
    );
    assert_eq!(
        journal.account(SENDER).unwrap().nonce,
        FinalChainNonce::from_u64(2)
    );
    assert_eq!(
        journal.account(SENDER).unwrap().balance.value(),
        &num_bigint::BigInt::from(9_500_000)
    );
    let mut tx = transaction(false);
    tx.receiver = Some([0x88; 20]);
    tx.nonce = FinalChainNonce::from_u64(2);
    let next = execute(&mut journal, &tx, InstructionPhase::Cacti);
    assert_eq!(next.status, CodeExecutionStatus::Success);
    assert_eq!(next.gas_used.as_u64(), 21_000);
    assert_eq!(
        journal.account(SENDER).unwrap().nonce,
        FinalChainNonce::from_u64(3)
    );
    assert_eq!(
        journal.account(SENDER).unwrap().balance.value(),
        &num_bigint::BigInt::from(9_479_000)
    );
}

struct IdentityPrecompile;
impl NativeAddressClassifier for IdentityPrecompile {
    fn is_native_address(&self, _: FinalChainBlockNumber, address: [u8; 20]) -> bool {
        address[..19] == [0; 19] && address[19] == 4
    }
}

#[test]
fn corrected_copy_valid_range_returns_independently_seeded_bytes() {
    let mut identity = [0; 20];
    identity[19] = 4;
    let mut code = vec![0x60, 0x2a, 0x60, 0, 0x52];
    let mut invoke = call(identity, 0xf1);
    invoke[5] = 32;
    code.extend(invoke);
    code.extend(return_data_copy(integer_word(32), ZERO, integer_word(32)));
    code.pop(); // Continue after the copy instead of STOP.
    code.extend([0x60, 32, 0x60, 32, 0xf3]);
    for phase in [
        InstructionPhase::Californicum,
        InstructionPhase::Ficus,
        InstructionPhase::Cacti,
    ] {
        let mut reader = Reader::funded();
        reader.add_code(PARENT, code.clone());
        let mut journal = ExecutionJournal::new_with_correction_stage(
            reader,
            CorrectionStage::CheckedReturnDataCopy,
        );
        let mut sequence = PeriodConsensusSequence::new(block().period);
        let result = execute_top_level_call_with_native(
            &mut journal,
            &NoExternal,
            &IdentityPrecompile,
            &NoExternal,
            &mut UnusedPort,
            &mut sequence,
            &block(),
            &transaction(false),
            RULES,
            profile(CorrectionStage::CheckedReturnDataCopy, phase),
        )
        .unwrap();
        let TransactionExecutionResult::Executed(result) = result else {
            panic!("admission")
        };
        assert_eq!(result.status, CodeExecutionStatus::Success);
        assert_eq!(result.output, word(0x2a));
        assert_eq!(sequence.next_sequence(), 0);
    }
}
