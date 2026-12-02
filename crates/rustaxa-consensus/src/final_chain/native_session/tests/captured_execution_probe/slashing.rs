use super::*;

#[test]
fn captured_probe_preserves_slashing_error_controls() {
    for boundary in [None, Some(2)] {
        for gas in [0, 19_999, 20_000] {
            with_fixture(0, 1, boundary, |fixture| {
                let mut probe = fixture.probe();
                let request = fixture.malformed(gas);
                let raw = RawState::erroring();
                let quote = probe.prepare(&request, &raw).unwrap();
                let result = probe.invoke(&request, quote, &raw);
                if gas < 20_000 {
                    assert!(matches!(
                        result,
                        Ok(FinalChainNativeInvocationResult::InsufficientGas { .. })
                    ));
                } else if boundary.is_some() {
                    assert!(matches!(
                        result,
                        Err(FinalChainNativeSessionError::MalformedNestedSlashingProof(
                            _
                        ))
                    ));
                } else {
                    assert!(matches!(
                        result,
                        Ok(FinalChainNativeInvocationResult::Completed(_))
                    ));
                }
                assert_eq!(raw.reads.get(), 0);
                assert_eq!(raw.account_reads.get(), 0);
            });
        }
        with_fixture(0, 1, boundary, |fixture| {
            for input in [
                vec![0xde, 0xad, 0xbe, 0xef],
                SLASHING_COMMIT_DOUBLE_VOTING_PROOF_SELECTOR.to_vec(),
            ] {
                let selector_only = input == SLASHING_COMMIT_DOUBLE_VOTING_PROOF_SELECTOR;
                let mut probe = fixture.probe();
                let mut request = fixture.malformed(20_000);
                request.input = input;
                let result = completed(run(&mut probe, &request, &RawState::erroring()));
                assert!(matches!(
                    result.status,
                    FinalChainNativeStatus::ContractFailure { .. }
                ));
                assert!(result.output.is_empty());
                assert!(result.logs.is_empty());
                assert!(result.account_mutations.is_empty());
                assert!(result.raw_mutations.is_empty());
                if selector_only {
                    assert_eq!(result.gas_used.as_u64(), 20_000);
                }
            }
            let mut probe = fixture.probe();
            let mut request = request(0, OWNER, 200, 100_000);
            request.period = 2.into();
            assert!(
                matches!(probe.prepare(&request, &InvariantRead), Err(FinalChainNativeSessionError::StateRead(FinalChainNativeStateReadError::Invariant(message))) if message.contains("MalformedNestedSlashingProof"))
            );
        });
    }
}
