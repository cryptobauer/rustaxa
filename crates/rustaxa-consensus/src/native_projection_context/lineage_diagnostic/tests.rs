use super::super::tests::fixture;
use super::*;

#[cfg(feature = "synthetic-fixtures")]
#[test]
fn lineage_probe_dispatch_scope_and_result() {
    use rustaxa_types::concrete_state::{ConcreteRead, ConcreteStorageKey};
    fn hex32(s: &str) -> [u8; 32] {
        let mut out = [0; 32];
        for (i, value) in out.iter_mut().enumerate() {
            *value = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).unwrap();
        }
        out
    }
    let (mut context, mut projection) = fixture();
    let request = hex32("2fda07600a98939e6c86070d81711d6b93c5417aface40e5e378c25a7073d388");
    context.request_id = request;
    projection.generation = 5;
    projection.prior_state.period = 4;
    projection.prior_state.root =
        hex32("b934d70f36b020f10434857a9512ab00832370bfef875438cdb6e7ee58dd2b8e");
    projection.post_transaction_state.period = 5;
    projection.post_transaction_state.root =
        hex32("5caad406f2d49cc61580c81a9cfaab801bb1147f654117af9a016b5a8e3f33bd");
    let address = crate::final_chain::DPOS_CONTRACT_ADDRESS;
    let key = ConcreteStorageKey([9; 32]);
    context.invocations[0].raw_reads = vec![FinalChainNativeRawRead {
        address,
        key,
        value: ConcreteRead::Present(vec![1]),
    }];
    context.rewards.raw_reads = vec![FinalChainNativeRawRead {
        address,
        key,
        value: ConcreteRead::Present(vec![2]),
    }];
    let error = validate_raw_lineage(&context);
    let before = error.as_ref().unwrap_err().to_string();
    let mut output = Vec::new();
    dispatch_lineage_diagnostic(&error, &context, request, &projection, true, &mut output);
    assert!(
        String::from_utf8(output)
            .unwrap()
            .contains("comparison_record_complete=true")
    );
    assert_eq!(error.as_ref().unwrap_err().to_string(), before);
    let mut output = Vec::new();
    dispatch_lineage_diagnostic(&error, &context, request, &projection, false, &mut output);
    assert!(output.is_empty());
    for variant in 0..8 {
        let mut c = context.clone();
        let mut p = projection.clone();
        let mut r = request;
        match variant {
            0 => c.request_id[0] ^= 1,
            1 => r[0] ^= 1,
            2 => p.generation += 1,
            3 => p.prior_state.period += 1,
            4 => p.prior_state.root[0] ^= 1,
            5 => p.post_transaction_state.period += 1,
            6 => p.post_transaction_state.root[0] ^= 1,
            _ => {
                c.request_id[0] ^= 1;
                r[0] ^= 1;
            }
        }
        let mut output = Vec::new();
        dispatch_lineage_diagnostic(&error, &c, r, &p, true, &mut output);
        assert!(output.is_empty(), "variant {variant}");
    }
    for other in [Ok(()), Err(anyhow::anyhow!("different error"))] {
        let mut output = Vec::new();
        dispatch_lineage_diagnostic(&other, &context, request, &projection, true, &mut output);
        assert!(output.is_empty());
    }
}

#[cfg(feature = "synthetic-fixtures")]
#[test]
fn lineage_probe_scan_boundary_and_first_nonzero_indices() {
    use rustaxa_types::concrete_state::{ConcreteRead, ConcreteStorageKey};
    let (mut context, _) = fixture();
    let address = crate::final_chain::DPOS_CONTRACT_ADDRESS;
    let first = ConcreteStorageKey([8; 32]);
    let later = ConcreteStorageKey([9; 32]);
    let read = |key, value| FinalChainNativeRawRead {
        address,
        key,
        value: ConcreteRead::Present(vec![value]),
    };
    context.invocations[0].request.id.transaction = 7_u32.into();
    context.invocations[0].request.id.sequence = 11;
    context.invocations[0].raw_reads = vec![
        read(ConcreteStorageKey([1; 32]), 0),
        read(first, 1),
        read(later, 3),
    ];
    context.invocations[0].raw_mutations.clear();
    let mut next = context.invocations[0].clone();
    next.request.id.sequence = 12;
    next.raw_reads = vec![
        read(ConcreteStorageKey([1; 32]), 0),
        read(first, 2),
        read(later, 4),
    ];
    context.invocations.push(next);
    let f = first_lineage_failure(&context).unwrap().unwrap();
    assert_eq!(
        (f.address, f.key, f.prior, f.observed),
        (
            address,
            first,
            ConcreteRead::Present(vec![1]),
            ConcreteRead::Present(vec![2])
        )
    );
    assert_eq!(
        (
            f.prior_origin.phase_index,
            f.prior_origin.transaction,
            f.prior_origin.sequence,
            f.prior_origin.index
        ),
        (0, Some(7), Some(11), 1)
    );
    assert_eq!(
        (
            f.current_origin.phase_index,
            f.current_origin.transaction,
            f.current_origin.sequence,
            f.current_origin.index
        ),
        (1, Some(7), Some(12), 1)
    );
    context.invocations.truncate(1);
    context.invocations[0].raw_reads = vec![read(first, 1); 65535];
    context.rewards.raw_reads = vec![read(first, 2)];
    let f = first_lineage_failure(&context).unwrap().unwrap();
    assert_eq!(f.current_origin.index, 0);
    context.invocations[0].raw_reads.push(read(first, 1));
    assert!(first_lineage_failure(&context).is_err());
    let (_, projection) = fixture();
    let mut output = Vec::new();
    emit_lineage_diagnostic(&context, &projection, &mut output);
    let output = String::from_utf8(output).unwrap();
    assert!(output.contains("overflow=true"));
    assert!(!output.contains("comparison_record_complete=true"));
}

#[cfg(feature = "synthetic-fixtures")]
#[test]
fn lineage_probe_finds_first_read_and_delete_origins() {
    use rustaxa_types::concrete_state::{ConcreteRead, ConcreteStorageKey};
    let (mut context, projection) = fixture();
    let address = crate::final_chain::DPOS_CONTRACT_ADDRESS;
    let key = ConcreteStorageKey([8; 32]);
    context.invocations[0].raw_reads = vec![FinalChainNativeRawRead {
        address,
        key,
        value: ConcreteRead::Present(vec![1]),
    }];
    context.invocations[0].raw_mutations.clear();
    let mut next = context.invocations[0].clone();
    next.request.id.sequence = 1;
    next.raw_reads[0].value = ConcreteRead::Present(vec![2]);
    context.invocations.push(next);
    let failure = first_lineage_failure(&context).unwrap().unwrap();
    assert_eq!(
        (
            failure.prior_origin.operation,
            failure.prior_origin.phase_index,
            failure.prior_origin.index
        ),
        ("read", 0, 0)
    );
    assert_eq!(
        (
            failure.current_origin.phase_index,
            failure.current_origin.index,
            failure.same_phase
        ),
        (1, 0, true)
    );
    assert_eq!(failure.prior, ConcreteRead::Present(vec![1]));
    context.invocations[0]
        .raw_mutations
        .push(FinalChainNativeRawMutation {
            address,
            key,
            expected: ConcreteRead::Present(vec![1]),
            operation: FinalChainNativeRawOperation::Delete,
        });
    let failure = first_lineage_failure(&context).unwrap().unwrap();
    assert_eq!(failure.prior_origin.operation, "delete");
    assert_eq!(failure.prior, ConcreteRead::Present(vec![]));
    context.invocations.truncate(1);
    context.rewards.raw_reads = vec![FinalChainNativeRawRead {
        address,
        key,
        value: ConcreteRead::Present(vec![2]),
    }];
    let failure = first_lineage_failure(&context).unwrap().unwrap();
    assert_eq!(failure.current_origin.phase_index, 1);
    assert_eq!(failure.current_origin.transaction, None);
    assert!(!failure.same_phase);
    let mut output = Vec::new();
    emit_lineage_diagnostic(&context, &projection, &mut output);
    assert!(
        String::from_utf8(output)
            .unwrap()
            .contains("comparison_record_complete=true")
    );
    context.rewards.raw_reads[0].value = ConcreteRead::Present(vec![]);
    assert!(first_lineage_failure(&context).unwrap().is_none());
    context.rewards.raw_reads[0].value = ConcreteRead::Present(vec![1; 4097]);
    assert!(first_lineage_failure(&context).is_err());
    let mut output = Vec::new();
    emit_lineage_diagnostic(&context, &projection, &mut output);
    assert!(String::from_utf8(output).unwrap().contains("overflow=true"));
    struct Fail;
    impl std::io::Write for Fail {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("fail"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    emit_lineage_diagnostic(&context, &projection, &mut Fail);
    assert!(validate_raw_lineage(&context).is_err());
}
