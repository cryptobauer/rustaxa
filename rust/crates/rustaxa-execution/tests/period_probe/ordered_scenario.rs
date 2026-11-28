//! Runs the signed candidate through owned and borrowed probe paths.

use super::*;

pub(super) fn ordered_probe_scenario(
    directory: &Path,
    initialize: bool,
    correction: TestCorrectionPolicy,
    historical: bool,
    check_mismatch: bool,
) -> Result<ProbeReport> {
    let fixture = fixture();
    let mut report = Vec::new();
    std::fs::create_dir_all(directory)?;
    let application_path = directory.join("application");
    let concrete_path = directory.join("concrete");
    let (application, chain) = mixed_genesis::open_chain(&application_path, &fixture)?;
    let mut chain = correction.apply(chain);
    let concrete = if initialize {
        mixed_genesis::fresh_concrete(&concrete_path, &chain, &fixture)?
    } else {
        let observed = ConcreteStateLifecycle::inspect_existing(
            &concrete_path,
            chain.concrete_chain_identity()?,
        )?;
        ConcreteStateLifecycle::open(
            &concrete_path,
            chain.concrete_chain_identity()?,
            observed.committed,
        )?
    };
    chain.hydrate_concrete_genesis_accounts(concrete.prior_reader())?;
    initialize_and_recover_final_chain_application_state_at_joint_startup(
        &chain,
        &StartupLeaf(&concrete),
    )?;
    let observed = concrete.observation()?;
    let policy = PbftSystemExecutionPolicy::new(
        bytes(&fixture["configuration"]["hardforks"]["ficus"]["bridge_contract_address"])
            .try_into()
            .unwrap(),
        0,
        1000,
        fixture["configuration"]["dpos"]["delegation_delay"]
            .as_u64()
            .unwrap(),
    )?;
    let key = SigningKey::from_slice(&bytes(&fixture["inputs"]["pbft_private_key"])).unwrap();
    let author = hash(&key.verifying_key().to_encoded_point(false).as_bytes()[1..])[12..]
        .try_into()
        .unwrap();
    // This synthetic kernel context has no qualified native digest or enrollment.
    let facts = PbftExecutionContextFacts {
        schedule: PbftExecutionSchedule::new(
            fixture["configuration"]["chain_id"].as_u64().unwrap(),
            application
                .metadata()
                .genesis_hash()?
                .unwrap()
                .try_into()
                .unwrap(),
            hash(&serde_json::to_vec(&fixture["configuration"])?),
            Some(if historical { 2.into() } else { 1.into() }),
        ),
        period: 1.into(),
        previous_pbft_hash: [0; 32],
        prior: observed.committed,
        native_prior_digest: [0; 32],
        delayed: chain.pending_delayed_identity(1.into(), 0.into())?,
        concrete_provenance_digest: hash(&observed.provenance_rlp),
        concrete_generation: observed.generation,
        owner_generation: 1,
        state_api_epoch: 1,
        instruction_phase: chain.pbft_execution_instruction_phase(1.into()),
        cornus: chain.pbft_execution_cornus(1.into()),
        author,
        timestamp: 1,
        gas_limit: chain.pbft_execution_block_gas_limit().as_u64(),
        system_policy_digest: policy.digest(),
    };
    drop(concrete);
    drop(chain);
    drop(application);
    let before_application = logical_rows(&application_path, true)?;
    let before_concrete = logical_rows(&concrete_path, false)?;
    let (application, chain) = mixed_genesis::open_chain(&application_path, &fixture)?;
    let mut chain = correction.apply(chain);
    let reader = rustaxa_storage::ConcreteStateReader::open_historical_read_only(
        &concrete_path,
        observed.committed,
        observed.committed,
    )?;
    chain.hydrate_concrete_genesis_accounts(&reader)?;
    drop(reader);
    let owner = ConcreteStateLifecycle::open(
        &concrete_path,
        chain.concrete_chain_identity()?,
        observed.committed,
    )?;
    initialize_and_recover_final_chain_application_state_at_joint_startup(
        &chain,
        &StartupLeaf(&owner),
    )?;
    drop(owner);
    let binding = SyntheticKernelBinding {
        chain: &chain,
        path: &concrete_path,
        expected: facts.clone(),
    };
    let prefix: Vec<_> = fixture["periods"][0]["transactions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tx| bytes(&tx["signed_rlp"]))
        .chain(std::iter::once(bytes(
            &fixture["periods"][1]["transactions"][0]["signed_rlp"],
        )))
        .collect();
    let good = request(&fixture, facts.clone(), prefix.clone());
    if check_mismatch {
        let owner = ConcreteStateLifecycle::open(
            &concrete_path,
            chain.concrete_chain_identity()?,
            observed.committed,
        )?;
        let before = owner.observation()?;
        let mut corrected = facts.clone();
        corrected.schedule = PbftExecutionSchedule::new(
            corrected.schedule.chain_id(),
            application
                .metadata()
                .genesis_hash()?
                .unwrap()
                .try_into()
                .unwrap(),
            hash(&serde_json::to_vec(&fixture["configuration"])?),
            Some(1.into()),
        );
        let mismatch = request(&fixture, corrected.clone(), prefix.clone());
        let mismatch_binding = BorrowedSyntheticKernelBinding {
            chain: &chain,
            owner: &owner,
            expected: corrected,
        };
        let mut events = Observed::default();
        let result = probe_period_with_observer(
            &chain,
            owner.borrow_execution_probe()?,
            Arc::new(owner.open_retained_checkpoint(facts.delayed)?),
            &mismatch,
            &policy,
            &mismatch_binding,
            &mut events,
        )?;
        assert_eq!(
            result,
            PbftExecutionValidation::Unavailable {
                request_digest: mismatch.digest(),
                reason: PbftExecutionUnavailable::UnsupportedRules,
            }
        );
        assert!(events.entered.is_empty());
        assert!(events.completed.is_empty());
        assert_eq!(owner.observation()?, before);
    }
    let open = || -> Result<(ConcreteExecutionProbe, Arc<ConcreteCheckpointReaders>)> {
        let retained = if observed.committed == facts.delayed {
            vec![observed.committed]
        } else {
            vec![observed.committed, facts.delayed]
        };
        Ok((
            ConcreteExecutionProbe::open_read_only(
                &concrete_path,
                observed.committed,
                observed.committed,
            )?,
            Arc::new(ConcreteCheckpointReaders::open_read_only(
                &concrete_path,
                observed.committed,
                retained,
            )?),
        ))
    };
    let (probe, delayed) = open()?;
    let mut positive = Observed::default();
    let positive_result = probe_period_with_observer(
        &chain,
        probe,
        delayed,
        &good,
        &policy,
        &binding,
        &mut positive,
    )?;
    assert!(matches!(
        positive_result,
        PbftExecutionValidation::Valid {
            executed_transactions: 12,
            ..
        }
    ));
    assert_eq!(positive.entered, (0..12).collect::<Vec<_>>());
    assert_eq!(positive.completed.len(), 12);
    assert_eq!(
        positive
            .completed
            .iter()
            .map(|event| event.0)
            .collect::<Vec<_>>(),
        (0..12).collect::<Vec<_>>()
    );
    let (_, result, native, raw_writes, _) = &positive.completed[11];
    assert!(matches!(
        result,
        rustaxa_evm::contracts::TransactionExecutionResult::Executed(
            rustaxa_evm::contracts::ExecutedTransactionResult {
                status: rustaxa_evm::contracts::CodeExecutionStatus::Success,
                ..
            }
        )
    ));
    assert_eq!(native.len(), 1);
    assert_eq!(
        native[0].status,
        rustaxa_evm::contracts::CodeExecutionStatus::Success
    );
    assert_eq!(native[0].invocation.id.sequence, 0);
    assert_eq!(native[0].invocation.id.transaction.as_u32(), 11);
    assert_eq!(
        native[0].disposition,
        rustaxa_evm::contracts::ConsensusNativeDisposition::Normal
    );
    report.push((positive_result.clone(), positive.clone()));
    let mut dpos = [0; 20];
    dpos[19] = 0xfe;
    assert_eq!(native[0].invocation.contract, dpos);
    assert_eq!(native[0].invocation.state_address, dpos);
    assert_eq!(
        native[0].invocation.caller.as_slice(),
        bytes(&fixture["inputs"]["validator_owner"]).as_slice()
    );
    let mut commission_input = vec![0xf0, 0x00, 0x32, 0x2c];
    commission_input.extend([0; 12]);
    commission_input.extend(bytes(&fixture["inputs"]["validator"]));
    commission_input.extend([0; 31]);
    commission_input.push(100);
    assert_eq!(native[0].invocation.input, commission_input);
    assert_eq!(native[0].gas_used, native[0].required_gas);
    assert!(*raw_writes > 0);
    let mut slash = [0; 20];
    slash[19] = 0xee;
    let mut ordinary_controls = Vec::new();
    use rustaxa_evm::contracts::{
        CodeExecutionError, CodeExecutionStatus, ConsensusNativeDisposition, NativeContractFailure,
    };
    let retired_claim_all = [0x09, 0xb7, 0x2e, 0x00];
    for (receiver, input, gas, status) in [
        (
            [0x44; 20],
            malformed(),
            100_000,
            CodeExecutionStatus::Success,
        ),
        (
            slash,
            malformed(),
            30_000,
            CodeExecutionStatus::Failure(CodeExecutionError::OutOfGas),
        ),
        (
            dpos,
            retired_claim_all.to_vec(),
            100_000,
            CodeExecutionStatus::Failure(CodeExecutionError::Native(NativeContractFailure {
                error: "no method with id: 0x09b72e00".into(),
            })),
        ),
    ] {
        let mut ordinary = prefix.clone();
        ordinary.push(transaction(&fixture, 12, receiver, &input, gas));
        ordinary.push(transaction(&fixture, 13, [0x44; 20], &[], 100_000));
        let ordinary = request(&fixture, facts.clone(), ordinary);
        let (probe, delayed) = open()?;
        let mut events = Observed::default();
        let ordinary_result = probe_period_with_observer(
            &chain,
            probe,
            delayed,
            &ordinary,
            &policy,
            &binding,
            &mut events,
        )?;
        assert!(matches!(
            ordinary_result,
            PbftExecutionValidation::Valid {
                executed_transactions: 14,
                ..
            }
        ));
        assert_eq!(events.entered, (0..14).collect::<Vec<_>>());
        assert_eq!(events.completed.len(), 14);
        assert_eq!(events.completed[..12], positive.completed);
        let rustaxa_evm::contracts::TransactionExecutionResult::Executed(result) =
            &events.completed[12].1
        else {
            panic!("ordinary control must pass transaction admission");
        };
        assert_eq!(result.status, status);
        assert!(result.logs.is_empty());
        if receiver == dpos {
            assert_eq!(result.gas_used.as_u64(), 21_208);
            assert!(result.output.is_empty());
            let (_, _, native, raw_writes, _) = &events.completed[12];
            let [call] = native.as_slice() else {
                panic!("expected one retired selector call");
            };
            assert_eq!(call.status, status);
            assert_eq!(call.required_gas.as_u64(), 0);
            assert_eq!(call.gas_used.as_u64(), 0);
            assert_eq!(
                call.disposition,
                ConsensusNativeDisposition::OwnFrameReverted
            );
            assert!(call.output.is_empty() && call.logs.is_empty());
            assert_eq!(*raw_writes, 0);
            assert_eq!(call.invocation.id.sequence, 1);
        }
        assert!(matches!(
            &events.completed[13].1,
            rustaxa_evm::contracts::TransactionExecutionResult::Executed(
                rustaxa_evm::contracts::ExecutedTransactionResult {
                    status: rustaxa_evm::contracts::CodeExecutionStatus::Success,
                    ..
                }
            )
        ));
        report.push((ordinary_result.clone(), events.clone()));
        ordinary_controls.push((ordinary, events, ordinary_result));
    }
    let mut bad = prefix;
    bad.push(transaction(&fixture, 12, slash, &malformed(), 1_000_000));
    bad.push(transaction(&fixture, 13, [0x44; 20], &[], 100_000));
    let bad = request(&fixture, facts.clone(), bad);
    let mut negative_results = Vec::new();
    for _ in 0..2 {
        let (probe, delayed) = open()?;
        let mut attempt_events = Observed::default();
        let invalid_result = probe_period_with_observer(
            &chain,
            probe,
            delayed,
            &bad,
            &policy,
            &binding,
            &mut attempt_events,
        )?;
        if historical {
            assert_historical_malformed(&invalid_result, &attempt_events, &positive);
        } else {
            assert!(matches!(
                invalid_result,
                PbftExecutionValidation::Invalid {
                    transaction_position: 12,
                    cause: PbftExecutionHardError::MalformedNestedSlashingProof(_),
                    ..
                }
            ));
            assert_eq!(attempt_events.entered, (0..13).collect::<Vec<_>>());
            assert_eq!(attempt_events.completed, positive.completed);
        }
        report.push((invalid_result.clone(), attempt_events.clone()));
        let after = ConcreteStateLifecycle::inspect_existing(
            &concrete_path,
            chain.concrete_chain_identity()?,
        )?;
        assert_eq!(after.committed, observed.committed);
        assert_eq!(after.generation, observed.generation);
        assert_eq!(after.pending_marker_rlp, observed.pending_marker_rlp);
        assert_eq!(after.provenance_rlp, observed.provenance_rlp);
        negative_results.push((invalid_result, attempt_events));
    }
    // A hard failure does not poison a fresh candidate's sequence or state.
    let (probe, delayed) = open()?;
    let mut fresh = Observed::default();
    let fresh_result =
        probe_period_with_observer(&chain, probe, delayed, &good, &policy, &binding, &mut fresh)?;
    assert!(matches!(
        fresh_result,
        PbftExecutionValidation::Valid {
            executed_transactions: 12,
            ..
        }
    ));
    assert_eq!(fresh.entered, positive.entered);
    assert_eq!(fresh.completed, positive.completed);
    report.push((fresh_result, fresh.clone()));
    let (probe, delayed) = open()?;
    assert_eq!(
        probe_period(&chain, probe, delayed, &good, &policy, &binding)?,
        positive_result
    );
    {
        let owner = ConcreteStateLifecycle::open(
            &concrete_path,
            chain.concrete_chain_identity()?,
            observed.committed,
        )?;
        let owner_before = owner.observation()?;
        let borrowed_binding = BorrowedSyntheticKernelBinding {
            chain: &chain,
            owner: &owner,
            expected: facts.clone(),
        };
        let delayed = || -> Result<Arc<ConcreteCheckpointReaders>> {
            let selected = chain.pending_delayed_identity(facts.period, facts.prior.period)?;
            ensure!(selected == facts.delayed);
            Ok(Arc::new(owner.open_retained_checkpoint(selected)?))
        };
        let run = |request: &PbftExecutionRequest, events: &mut Observed| {
            probe_period_with_observer(
                &chain,
                owner.borrow_execution_probe()?,
                delayed()?,
                request,
                &policy,
                &borrowed_binding,
                events,
            )
        };
        let mut borrowed_positive = Observed::default();
        assert_eq!(run(&good, &mut borrowed_positive)?, positive_result);
        assert_eq!(borrowed_positive.entered, positive.entered);
        assert_eq!(borrowed_positive.completed, positive.completed);
        assert_eq!(owner.observation()?, owner_before);
        for (ordinary, expected_events, expected_result) in ordinary_controls {
            let mut events = Observed::default();
            assert_eq!(run(&ordinary, &mut events)?, expected_result);
            assert_eq!(events.entered, expected_events.entered);
            assert_eq!(events.completed, expected_events.completed);
            assert_eq!(owner.observation()?, owner_before);
        }
        for (expected, expected_events) in negative_results {
            let mut events = Observed::default();
            assert_eq!(run(&bad, &mut events)?, expected);
            if historical {
                assert_historical_malformed(&expected, &events, &positive);
            } else {
                assert_eq!(events.entered, (0..13).collect::<Vec<_>>());
                assert_eq!(events.completed, positive.completed);
            }
            assert_eq!(events, expected_events);
            assert_eq!(owner.observation()?, owner_before);
        }
        let mut fresh = Observed::default();
        assert_eq!(run(&good, &mut fresh)?, positive_result);
        assert_eq!(fresh.entered, positive.entered);
        assert_eq!(fresh.completed, positive.completed);
        assert_eq!(
            probe_period(
                &chain,
                owner.borrow_execution_probe()?,
                delayed()?,
                &good,
                &policy,
                &borrowed_binding,
            )?,
            positive_result
        );
        assert_eq!(owner.observation()?, owner_before);
    }
    drop(binding);
    drop(chain);
    drop(application);
    assert_eq!(logical_rows(&application_path, true)?, before_application);
    assert_eq!(logical_rows(&concrete_path, false)?, before_concrete);
    Ok(ProbeReport {
        facts,
        outcomes: report,
    })
}

fn assert_historical_malformed(
    result: &PbftExecutionValidation,
    events: &Observed,
    positive: &Observed,
) {
    use rustaxa_evm::contracts::{
        CodeExecutionError, CodeExecutionStatus, ExecutedTransactionResult,
        TransactionExecutionResult,
    };
    assert!(matches!(
        result,
        PbftExecutionValidation::Valid {
            executed_transactions: 14,
            ..
        }
    ));
    assert_eq!(events.entered, (0..14).collect::<Vec<_>>());
    assert_eq!(events.completed.len(), 14);
    assert_eq!(events.completed[..12], positive.completed);
    assert!(matches!(
        &events.completed[12].1,
        TransactionExecutionResult::Executed(ExecutedTransactionResult {
            status: CodeExecutionStatus::Failure(CodeExecutionError::Native(_)),
            ..
        })
    ));
    assert!(matches!(
        &events.completed[13].1,
        TransactionExecutionResult::Executed(ExecutedTransactionResult {
            status: CodeExecutionStatus::Success,
            ..
        })
    ));
}
