//! Native port correction identity must match before execution.

use super::*;

struct StagePort(Option<CorrectionStage>);
impl NativeExecutionPort for StagePort {
    fn correction_stage(&self) -> Option<CorrectionStage> {
        self.0
    }
    fn prepare(
        &mut self,
        _: &NativeInvocation,
        _: &dyn NativeJournalRead,
    ) -> Result<NativeGasQuote, NativePortError> {
        panic!("mismatch must precede prepare")
    }
    fn invoke(
        &mut self,
        _: &NativeInvocation,
        _: NativeGasQuote,
        _: &dyn NativeJournalRead,
    ) -> Result<NativeInvocationResult, NativePortError> {
        panic!("mismatch must precede invoke")
    }
}
#[test]
fn port_identity_mismatch_has_no_reader_sequence_or_journal_effects() {
    for (stage, port_stage) in [
        (STAGE, Some(CorrectionStage::Historical)),
        (STAGE, None),
        (CorrectionStage::Historical, Some(STAGE)),
    ] {
        for create in [false, true] {
            let mut journal = ExecutionJournal::new_with_correction_stage(Reader::funded(), stage);
            let mut port = StagePort(port_stage);
            let mut sequence = PeriodConsensusSequence::new(1.into());
            let mut transaction = tx(PARENT, 1, vec![]);
            if create {
                transaction.kind = ExecutionTransactionKind::Create;
                transaction.receiver = None;
            }
            let execute = if create {
                execute_top_level_create_with_native
            } else {
                execute_top_level_call_with_native
            };
            let error = execute(
                &mut journal,
                &External,
                &External,
                &External,
                &mut port,
                &mut sequence,
                &block(),
                &transaction,
                RULES,
                profile(stage),
            )
            .unwrap_err();
            assert!(
                matches!(error,ExecutionDriverError::Native(NativeAdapterError::CorrectionStageMismatch {journal: got,port: got_port}) if got==stage && got_port==port_stage)
            );
            assert_eq!(journal.reader().reads.load(Ordering::Relaxed), 0);
            assert_eq!(sequence.next_sequence(), 0);
            assert!(journal.logs().is_empty());
            assert_eq!(journal.refund(), 0);
            let error =
                invoke_native(&mut journal, &mut port, &invocation(vec![], 20_000)).unwrap_err();
            assert_eq!(
                error,
                NativeAdapterError::CorrectionStageMismatch {
                    journal: stage,
                    port: port_stage
                }
            );
            assert_eq!(journal.reader().reads.load(Ordering::Relaxed), 0);
            assert!(
                journal
                    .settle_transaction()
                    .unwrap()
                    .native_invocations
                    .is_empty()
            );
        }
    }
}
