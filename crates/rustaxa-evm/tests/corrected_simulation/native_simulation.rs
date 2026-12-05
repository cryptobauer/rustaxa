//! Corrected simulation and estimation with real native sessions.

use super::*;

fn with_chain(test: impl FnOnce(&FinalChain)) {
    let path = crate::test_paths::new_path("corrected-simulation");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        1_000_000.into(),
        0,
        vec![],
        vec![],
        GenesisDposConfig::default(),
        FinalChainRewardsConfig {
            cornus_period: 0.into(),
            ..Default::default()
        },
    )
    .unwrap()
    .with_correction_stage(STAGE);
    test(&chain);
    drop(chain);
    drop(storage);
    std::fs::remove_dir_all(&path).unwrap();
}
fn malformed() -> Vec<u8> {
    let mut result = vec![0xfa, 0xc7, 0xc9, 0x4a];
    for value in [64_u64, 128, 1] {
        let mut word = [0; 32];
        word[24..].copy_from_slice(&value.to_be_bytes());
        result.extend_from_slice(&word);
    }
    result.push(0xc0);
    result.resize(4 + 128, 0);
    let mut word = [0; 32];
    word[31] = 1;
    result.extend_from_slice(&word);
    result.push(0xc0);
    result.resize(4 + 192, 0);
    result
}
fn native_parent(gas: u16, input: &[u8], create: bool) -> Vec<u8> {
    // Store proof bytes in memory so the same fixture also runs as CREATE initcode.
    let mut code = Vec::new();
    for (index, chunk) in input.chunks(32).enumerate() {
        let mut word = [0; 32];
        word[..chunk.len()].copy_from_slice(chunk);
        code.push(0x7f);
        code.extend_from_slice(&word);
        code.push(0x61);
        code.extend_from_slice(&((index * 32) as u16).to_be_bytes());
        code.push(0x52);
    }
    code.extend_from_slice(&[0x60, 0, 0x60, 0, 0x61]);
    code.extend_from_slice(&(input.len() as u16).to_be_bytes());
    code.extend_from_slice(&[0x60, 0, 0x60, 0, 0x73]);
    code.extend_from_slice(&SLASH);
    code.push(0x61);
    code.extend_from_slice(&gas.to_be_bytes());
    code.extend_from_slice(&[0xf1, 0x50, 0x60, 9, 0x60, 1, 0x55]);
    if create {
        code.extend_from_slice(&[0x60, 0, 0x60, 0, 0xf3]);
    } else {
        code.push(0);
    }
    code
}
fn native_factory<'a>(
    chain: &'a FinalChain,
    selected: &SimulationBinding,
    sequences: Arc<Mutex<Vec<u64>>>,
) -> Result<Port<mixed_native::SimulationNativeExecutionPort<'a>>, NativePortError> {
    // This synthetic owner fixes configuration and state selection. Production
    // adapters must authenticate their concrete root against the native owner.
    assert_eq!(selected.state.period, FinalChainBlockNumber::GENESIS);
    assert_eq!(selected.state.state_root, [0x44; 32]);
    assert_eq!(selected.block.chain_id, 666);
    assert_eq!(selected.profile, binding(&Reader::new(), STAGE).profile);
    let inner = mixed_native::SimulationNativeExecutionPort::new(
        chain
            .begin_native_simulation(selected.state.period)
            .map_err(|error| NativePortError::Domain(format!("{error:?}")))?,
    );
    let stage = inner.correction_stage();
    Ok(Port {
        inner,
        binding: selected.clone(),
        stage,
        sequences,
    })
}

#[test]
fn actual_nested_native_hard_error_stops_call_create_and_estimate_mapper() {
    with_chain(|chain| {
        for create in [false, true] {
            let mut reader = Reader::new();
            let code = native_parent(20_000, &malformed(), create);
            reader.add_account(PARENT, 0, Some(code.clone()));
            let before = reader.accounts.clone();
            let simulation = CorrectedSimulation::new(&reader, binding(&reader, STAGE)).unwrap();
            let request = tx(create, if create { code } else { vec![] });
            let sequences = Arc::new(Mutex::new(Vec::new()));
            let error = simulation
                .with_native(
                    &External,
                    &External,
                    &External,
                    |origin| native_factory(chain, origin, sequences.clone()),
                    &request,
                )
                .unwrap_err();
            assert!(matches!(
                error,
                SimulationError::Execution(rustaxa_evm::driver::ExecutionDriverError::Native(
                    rustaxa_evm::native::NativeAdapterError::Port(
                        NativePortError::MalformedNestedSlashingProof(_)
                    )
                ))
            ));
            assert_eq!(*sequences.lock().unwrap(), vec![0]);
            let factories = Cell::new(0);
            let error = simulation
                .estimate_with_native(
                    &External,
                    &External,
                    &External,
                    |origin| {
                        factories.set(factories.get() + 1);
                        native_factory(chain, origin, sequences.clone())
                    },
                    &request,
                    |_| -> EstimateProbe { panic!("hard error entered mapper") },
                )
                .unwrap_err();
            assert!(matches!(
                error,
                EstimateError::Callback(SimulationError::Execution(
                    rustaxa_evm::driver::ExecutionDriverError::Native(
                        rustaxa_evm::native::NativeAdapterError::Port(
                            NativePortError::MalformedNestedSlashingProof(_)
                        )
                    )
                ))
            ));
            assert_eq!(factories.get(), 1);
            assert_eq!(*sequences.lock().unwrap(), vec![0, 0]);
            assert_eq!(reader.accounts, before);
        }
    });
}

#[test]
fn actual_native_estimate_probes_and_retry_use_fresh_sequence_and_state() {
    with_chain(|chain| {
        let mut reader = Reader::new();
        let mut code = native_parent(19_999, &malformed(), false);
        assert_eq!(code.pop(), Some(0));
        // Nonempty calldata reverts after the native attempt and storage write.
        let revert_target = u16::try_from(code.len() + 6).unwrap();
        code.extend_from_slice(&[0x36, 0x61]);
        code.extend_from_slice(&revert_target.to_be_bytes());
        code.extend_from_slice(&[0x57, 0, 0x5b, 0x60, 0, 0x60, 0, 0xfd]);
        reader.add_account(PARENT, 0, Some(code));
        let before = reader.accounts.clone();
        let simulation = CorrectedSimulation::new(&reader, binding(&reader, STAGE)).unwrap();
        let sequences = Arc::new(Mutex::new(Vec::new()));
        let factories = Cell::new(0);
        let estimate = simulation
            .estimate_with_native(
                &External,
                &External,
                &External,
                |origin| {
                    factories.set(factories.get() + 1);
                    native_factory(chain, origin, sequences.clone())
                },
                &tx(false, vec![]),
                |result| match result {
                    TransactionExecutionResult::Executed(result) => match result.status {
                        CodeExecutionStatus::Success => EstimateProbe::Success {
                            gas_used: result.gas_used.as_u64(),
                        },
                        CodeExecutionStatus::Failure(_) => EstimateProbe::CodeFailure {
                            error: "candidate failed".into(),
                        },
                    },
                    TransactionExecutionResult::ConsensusFailure(_) => {
                        EstimateProbe::ConsensusFailure {
                            error: "admission failed".into(),
                        }
                    }
                },
            )
            .unwrap();
        assert!(estimate >= 21_000);
        assert!(factories.get() > 1);
        assert!(sequences.lock().unwrap().len() >= 2);
        assert!(
            sequences
                .lock()
                .unwrap()
                .iter()
                .all(|sequence| *sequence == 0)
        );
        let failed = tx(false, vec![1]);
        let prepares_before_failure = sequences.lock().unwrap().len();
        let failed = simulation
            .with_native(
                &External,
                &External,
                &External,
                |origin| native_factory(chain, origin, sequences.clone()),
                &failed,
            )
            .unwrap();
        assert_eq!(sequences.lock().unwrap().len(), prepares_before_failure + 1);
        assert_eq!(
            executed(failed.execution).status,
            CodeExecutionStatus::Failure(CodeExecutionError::Revert)
        );
        let first = simulation
            .with_native(
                &External,
                &External,
                &External,
                |origin| native_factory(chain, origin, sequences.clone()),
                &tx(false, vec![]),
            )
            .unwrap();
        let second = simulation
            .with_native(
                &External,
                &External,
                &External,
                |origin| native_factory(chain, origin, sequences.clone()),
                &tx(false, vec![]),
            )
            .unwrap();
        assert_eq!(first, second);
        assert_eq!(
            executed(first.execution).status,
            CodeExecutionStatus::Success
        );
        assert!(
            sequences
                .lock()
                .unwrap()
                .iter()
                .all(|sequence| *sequence == 0)
        );
        assert_eq!(reader.accounts, before);
    });
}
