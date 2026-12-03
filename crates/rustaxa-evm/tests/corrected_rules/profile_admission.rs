//! Profile and correction stage validation for execution entry points.

use super::*;

#[test]
fn all_entry_variants_reject_both_mismatch_directions_before_effects() {
    for (journal_stage, requested) in [
        (
            CorrectionStage::Historical,
            CorrectionStage::TransientRollback,
        ),
        (
            CorrectionStage::TransientRollback,
            CorrectionStage::Historical,
        ),
        (
            CorrectionStage::Historical,
            CorrectionStage::SingleSelfDestructRefund,
        ),
        (
            CorrectionStage::SingleSelfDestructRefund,
            CorrectionStage::Historical,
        ),
        (
            CorrectionStage::TransientRollback,
            CorrectionStage::SingleSelfDestructRefund,
        ),
        (
            CorrectionStage::SingleSelfDestructRefund,
            CorrectionStage::TransientRollback,
        ),
        (
            CorrectionStage::Historical,
            CorrectionStage::CheckedReturnDataCopy,
        ),
        (
            CorrectionStage::CheckedReturnDataCopy,
            CorrectionStage::Historical,
        ),
        (
            CorrectionStage::TransientRollback,
            CorrectionStage::CheckedReturnDataCopy,
        ),
        (
            CorrectionStage::CheckedReturnDataCopy,
            CorrectionStage::TransientRollback,
        ),
        (
            CorrectionStage::SingleSelfDestructRefund,
            CorrectionStage::CheckedReturnDataCopy,
        ),
        (
            CorrectionStage::CheckedReturnDataCopy,
            CorrectionStage::SingleSelfDestructRefund,
        ),
        (
            CorrectionStage::Historical,
            CorrectionStage::BoundedFalconAbi,
        ),
        (
            CorrectionStage::BoundedFalconAbi,
            CorrectionStage::Historical,
        ),
        (
            CorrectionStage::TransientRollback,
            CorrectionStage::BoundedFalconAbi,
        ),
        (
            CorrectionStage::BoundedFalconAbi,
            CorrectionStage::TransientRollback,
        ),
        (
            CorrectionStage::SingleSelfDestructRefund,
            CorrectionStage::BoundedFalconAbi,
        ),
        (
            CorrectionStage::BoundedFalconAbi,
            CorrectionStage::SingleSelfDestructRefund,
        ),
        (
            CorrectionStage::CheckedReturnDataCopy,
            CorrectionStage::BoundedFalconAbi,
        ),
        (
            CorrectionStage::BoundedFalconAbi,
            CorrectionStage::CheckedReturnDataCopy,
        ),
    ] {
        for variant in 0..6 {
            let mut journal =
                ExecutionJournal::new_with_correction_stage(Reader::funded(), journal_stage);
            journal.set_transient_storage(PARENT, KEY, [7; 32]);
            let mut observer = TraceCollector::default();
            let mut sequence = PeriodConsensusSequence::new(block().period);
            let mut port = UnusedPort;
            let tx = transaction(variant >= 3);
            let p = profile(requested, InstructionPhase::Cacti);
            let result = match variant {
                0 => execute_top_level_call(
                    &mut journal,
                    &NoExternal,
                    &NoExternal,
                    &block(),
                    &tx,
                    RULES,
                    p,
                ),
                1 => execute_top_level_call_with_trace(
                    &mut journal,
                    &NoExternal,
                    &NoExternal,
                    &block(),
                    &tx,
                    RULES,
                    p,
                    &mut observer,
                ),
                2 => execute_top_level_call_with_native(
                    &mut journal,
                    &NoExternal,
                    &NoExternal,
                    &NoExternal,
                    &mut port,
                    &mut sequence,
                    &block(),
                    &tx,
                    RULES,
                    p,
                ),
                3 => execute_top_level_create(
                    &mut journal,
                    &NoExternal,
                    &NoExternal,
                    &block(),
                    &tx,
                    RULES,
                    p,
                ),
                4 => execute_top_level_create_with_trace(
                    &mut journal,
                    &NoExternal,
                    &NoExternal,
                    &block(),
                    &tx,
                    RULES,
                    p,
                    &mut observer,
                ),
                5 => execute_top_level_create_with_native(
                    &mut journal,
                    &NoExternal,
                    &NoExternal,
                    &NoExternal,
                    &mut port,
                    &mut sequence,
                    &block(),
                    &tx,
                    RULES,
                    p,
                ),
                _ => unreachable!(),
            };
            assert_eq!(
                result,
                Err(ExecutionDriverError::CorrectionStageMismatch {
                    journal: journal_stage,
                    profile: requested
                })
            );
            assert_eq!(journal.reader().reads.load(Ordering::Relaxed), 0);
            assert_eq!(sequence.next_sequence(), 0);
            assert!(observer.events().is_empty());
            assert!(journal.logs().is_empty());
            assert_eq!(journal.refund(), 0);
            assert_eq!(journal.transient_storage(PARENT, KEY), [7; 32]);
            let sender = journal.account(SENDER).unwrap();
            assert_eq!(sender.nonce, FinalChainNonce::from_u64(1));
            assert_eq!(
                sender.balance.value(),
                &num_bigint::BigInt::from(10_000_000_u64)
            );
            assert!(
                journal
                    .settle_transaction()
                    .unwrap()
                    .writes
                    .accounts
                    .is_empty()
            );
        }
    }
}

#[test]
fn historical_wrappers_reject_corrections_before_reads_or_native_factory() {
    for stage in [
        CorrectionStage::TransientRollback,
        CorrectionStage::SingleSelfDestructRefund,
        CorrectionStage::CheckedReturnDataCopy,
        CorrectionStage::BoundedFalconAbi,
    ] {
        let reader = Reader::funded();
        let p = profile(stage, InstructionPhase::Ficus);
        let tx = transaction(false);
        assert_eq!(
            simulate_ordinary(&reader, &NoExternal, &NoExternal, &block(), &tx, RULES, p),
            Err(SimulationError::UnsupportedCorrectionStage(stage))
        );
        assert_eq!(
            simulate_with_native(
                &reader,
                &NoExternal,
                &NoExternal,
                &NoExternal,
                |_| -> Result<UnusedPort, NativePortError> { panic!("factory must not run") },
                &block(),
                &tx,
                RULES,
                p
            ),
            Err(SimulationError::UnsupportedCorrectionStage(stage))
        );
        let expected = StructuredTraceRunnerError::UnsupportedCorrectionStage(stage);
        assert_eq!(
            run_structured_trace(
                &reader,
                &NoExternal,
                &NoExternal,
                &block(),
                &[],
                std::slice::from_ref(&tx),
                RULES,
                p
            )
            .unwrap_err(),
            expected
        );
        assert_eq!(
            run_structured_trace_with_native(
                &reader,
                &NoExternal,
                &NoExternal,
                &NoExternal,
                |_, _| -> Result<UnusedPort, NativePortError> { panic!("factory must not run") },
                &block(),
                &[],
                std::slice::from_ref(&tx),
                RULES,
                p
            )
            .unwrap_err(),
            expected
        );
        assert_eq!(reader.reads.load(Ordering::Relaxed), 0);
    }
}
