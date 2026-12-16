//! Checks how the activation period and execution context bind the candidate bytes.

use super::*;
use ethereum_types::U256;
use k256::ecdsa::SigningKey;
use k256::ecdsa::signature::hazmat::PrehashSigner;

use super::fixtures::*;

fn signed_transaction(nonce: u64) -> LegacyTransactionEnvelope {
    signed_transaction_for_chain(nonce, 841)
}

fn signed_transaction_for_chain(nonce: u64, chain_id: u64) -> LegacyTransactionEnvelope {
    signed_transfer(1, nonce, chain_id, 1)
}

fn signed_transfer(signer: u8, nonce: u64, chain_id: u64, value: u64) -> LegacyTransactionEnvelope {
    let fields = |out: &mut RlpStream| {
        out.append(&nonce)
            .append(&1_u64)
            .append(&100_000_u64)
            .append(&[2_u8; 20].as_slice())
            .append(&value)
            .append_empty_data();
    };
    let mut unsigned = RlpStream::new_list(if chain_id == 0 { 6 } else { 9 });
    fields(&mut unsigned);
    if chain_id != 0 {
        unsigned.append(&chain_id).append(&0_u8).append(&0_u8);
    }
    let key = SigningKey::from_slice(&[signer; 32]).unwrap();
    let (sig, recovery) = key.sign_prehash(&hash(&unsigned.out())).unwrap();
    let sig = sig.to_bytes();
    let mut signed = RlpStream::new_list(9);
    fields(&mut signed);
    signed
        .append(
            &(if chain_id == 0 { 27 } else { chain_id * 2 + 35 } + u64::from(recovery.to_byte())),
        )
        .append(&U256::from_big_endian(&sig[..32]))
        .append(&U256::from_big_endian(&sig[32..]));
    LegacyTransactionEnvelope::decode(&signed.out()).unwrap()
}

#[test]
fn execution_schedule_boundary_and_enrollment_are_explicit() {
    let schedule = context().facts.schedule;
    assert!(schedule.verify_enrollment(None).is_err());
    assert_eq!(
        schedule.correction_stage(9.into()),
        CorrectionStage::Historical
    );
    assert_eq!(
        schedule.correction_stage(10.into()),
        CorrectionStage::SlashingHardError
    );
    assert_eq!(
        schedule.correction_stage(11.into()),
        CorrectionStage::SlashingHardError
    );
    schedule.verify_enrollment(Some(schedule.digest())).unwrap();
    let disabled = PbftExecutionSchedule::new(841, [1; 32], [2; 32], None);
    assert!(disabled.verify_enrollment(Some(schedule.digest())).is_err());
    let other_network = PbftExecutionSchedule::new(842, [1; 32], [2; 32], Some(10.into()));
    assert!(
        other_network
            .verify_enrollment(Some(schedule.digest()))
            .is_err()
    );
}

#[test]
fn execution_context_binds_each_execution_dependency() {
    let context = context();
    for change in 0..15 {
        let mut facts = context.facts.clone();
        match change {
            0 => facts.prior.state_root[0] ^= 1,
            1 => facts.native_prior_digest[0] ^= 1,
            2 => facts.delayed.state_root[0] ^= 1,
            3 => facts.concrete_provenance_digest[0] ^= 1,
            4 => facts.concrete_generation += 1,
            5 => facts.owner_generation += 1,
            6 => facts.state_api_epoch += 1,
            7 => facts.instruction_phase = PbftInstructionPhase::Cacti,
            8 => facts.cornus = false,
            9 => facts.author[0] ^= 1,
            10 => facts.timestamp += 1,
            11 => facts.gas_limit += 1,
            12 => facts.system_policy_digest[0] ^= 1,
            13 => facts.schedule.configuration[0] ^= 1,
            14 => facts.previous_pbft_hash[0] ^= 1,
            _ => unreachable!(),
        }
        assert_ne!(
            PbftExecutionContext::new(facts).unwrap().digest(),
            context.digest(),
            "dependency {change}"
        );
    }
    let mut facts = context.facts.clone();
    facts.state_api_epoch = 0;
    assert!(PbftExecutionContext::new(facts).is_err());
    let mut facts = context.facts;
    facts.prior.period = 8.into();
    assert!(PbftExecutionContext::new(facts).is_err());
}

#[test]
fn execution_snapshot_keeps_first_occurrence_and_owned_bytes() {
    let first = signed_transaction(1);
    let second = signed_transaction(2);
    let dag = vec![
        signed_dag(&[first.hash, second.hash], 1),
        signed_dag(&[first.hash], 2),
    ];
    let block = signed_block(&dag);
    let context = context();
    let mut lookups = vec![
        PbftExecutionTransactionLookup::Included {
            hash: second.hash,
            rlp: second.rlp.clone(),
        },
        PbftExecutionTransactionLookup::Included {
            hash: first.hash,
            rlp: first.rlp.clone(),
        },
    ];
    let snapshot =
        PbftExecutionSnapshot::new(block, dag, lookups.clone(), vec![], &context, limits())
            .unwrap();
    lookups.clear();
    assert_eq!(
        snapshot
            .transactions()
            .iter()
            .map(|tx| tx.hash)
            .collect::<Vec<_>>(),
        vec![first.hash, second.hash]
    );
    assert_eq!(snapshot.transactions()[0].rlp, first.rlp);
    let snapshot = Arc::new(snapshot);
    let mut changed = context.facts.clone();
    changed.state_api_epoch += 1;
    assert!(
        PbftExecutionRequest::new(snapshot, PbftExecutionContext::new(changed).unwrap()).is_err()
    );
}

#[test]
fn execution_snapshot_missing_and_limits_are_unavailable() {
    let transaction = signed_transaction(1);
    let dag = vec![signed_dag(&[transaction.hash], 1)];
    let block = signed_block(&dag);
    let context = context();
    assert_eq!(
        PbftExecutionSnapshot::new(
            block.clone(),
            dag.clone(),
            vec![PbftExecutionTransactionLookup::Missing {
                hash: transaction.hash
            }],
            vec![],
            &context,
            limits()
        )
        .unwrap_err(),
        PbftExecutionInputError::MissingTransaction(transaction.hash)
    );
    let small = PbftExecutionInputLimits {
        maximum_bytes: 1,
        ..limits()
    };
    assert_eq!(
        PbftExecutionSnapshot::new(block, dag, vec![], vec![], &context, small).unwrap_err(),
        PbftExecutionInputError::LocalLimit
    );
}

#[test]
fn execution_snapshot_rejects_changed_bytes_and_future_exclusion() {
    let transaction = signed_transaction(1);
    let dag = vec![signed_dag(&[transaction.hash], 1)];
    let block = signed_block(&dag);
    let context = context();
    let unprotected = signed_transaction_for_chain(1, 0);
    assert!(unprotected.signature_valid);
    assert_eq!(unprotected.chain_id, 0);
    let unprotected_dag = vec![signed_dag(&[unprotected.hash], 1)];
    let result = PbftExecutionSnapshot::new(
        signed_block(&unprotected_dag),
        unprotected_dag,
        vec![PbftExecutionTransactionLookup::Included {
            hash: unprotected.hash,
            rlp: unprotected.rlp,
        }],
        vec![],
        &context,
        limits(),
    );
    assert!(
        matches!(result, Err(PbftExecutionInputError::InvalidStructure(ref message)) if message.contains("PBFT_EXECUTION_TRANSACTION_CHAIN"))
    );
    let mut extra = dag[0].clone();
    let raw = Rlp::new(&extra.block_rlp);
    let mut expanded = RlpStream::new_list(9);
    for field in raw.iter() {
        expanded.append_raw(field.as_raw(), 1);
    }
    expanded.append(&1_u8);
    extra.block_rlp = expanded.out().to_vec();
    extra.hash = H256(hash(&extra.block_rlp));
    let result = PbftExecutionSnapshot::new(
        signed_block(&[extra.clone()]),
        vec![extra],
        vec![PbftExecutionTransactionLookup::Included {
            hash: transaction.hash,
            rlp: transaction.rlp.clone(),
        }],
        vec![],
        &context,
        limits(),
    );
    assert!(
        matches!(result, Err(PbftExecutionInputError::InvalidStructure(ref message)) if message.contains("PBFT_EXECUTION_DAG_SHAPE"))
    );
    let excluded = PbftExecutionTransactionLookup::Finalized {
        hash: transaction.hash,
        period: 10.into(),
        location_rlp: vec![0xc0],
    };
    assert!(
        PbftExecutionSnapshot::new(
            block.clone(),
            dag.clone(),
            vec![excluded],
            vec![],
            &context,
            limits()
        )
        .is_err()
    );
    let wrong = signed_transaction(2);
    assert!(
        PbftExecutionSnapshot::new(
            block.clone(),
            dag.clone(),
            vec![PbftExecutionTransactionLookup::Included {
                hash: transaction.hash,
                rlp: wrong.rlp
            }],
            vec![],
            &context,
            limits()
        )
        .is_err()
    );
    let mut changed = dag;
    changed[0].block_rlp.push(0);
    assert!(
        PbftExecutionSnapshot::new(block, changed, vec![], vec![], &context, limits()).is_err()
    );
}

#[test]
fn execution_authority_requires_bound_complete_report() {
    let request = empty_request();
    let report = PbftExecutionValidation::Valid {
        request_digest: request.digest(),
        executed_transactions: 0,
        system_transactions: vec![],
        results_digest: [1; 32],
    };
    let authority = ValidatedPbftExecution::from_report(request.clone(), report.clone())
        .unwrap()
        .unwrap();
    assert!(authority.matches(&request));
    let mut wrong = report;
    if let PbftExecutionValidation::Valid {
        ref mut executed_transactions,
        ..
    } = wrong
    {
        *executed_transactions = 1;
    }
    assert!(ValidatedPbftExecution::from_report(request.clone(), wrong).is_err());
    let unavailable = PbftExecutionValidation::Unavailable {
        request_digest: request.digest(),
        reason: PbftExecutionUnavailable::ExecutorUnavailable,
    };
    assert!(
        ValidatedPbftExecution::from_report(request, unavailable)
            .unwrap()
            .is_none()
    );
}

#[test]
fn signed_two_block_fixture_uses_cpp_finalization_order() -> Result<()> {
    let mut block = Vec::new();
    let mut dag = Vec::new();
    let mut lookups = Vec::new();
    let mut hashes = BTreeMap::new();
    for line in include_str!("../../../tests/fixtures/finalization_order/signed-inputs.txt").lines()
    {
        let (label, hex) = line.split_once(" RLP ").unwrap();
        let bytes = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let hash = H256(hash(&bytes));
        match label.split_whitespace().next().unwrap() {
            "PBFT" => block = bytes,
            "DAG" => dag.push(DagSyncBlockRlp {
                hash,
                block_rlp: bytes,
            }),
            name => {
                hashes.insert(name, hash);
                lookups.push(PbftExecutionTransactionLookup::Included { hash, rlp: bytes });
            }
        }
    }
    let snapshot = PbftExecutionSnapshot::new(block, dag, lookups, vec![], &context(), limits())?;
    assert_eq!(
        snapshot
            .transactions()
            .iter()
            .map(|tx| tx.hash)
            .collect::<Vec<_>>(),
        ["B1", "A1", "A2"].map(|name| hashes[name])
    );
    Ok(())
}

#[test]
fn finalization_order_keeps_nonce_ties_and_emits_each_group_at_its_last_position() {
    let inputs = [
        (1, 3),
        (2, 2),
        (3, 1),
        (1, 1),
        (2, 1),
        (1, 1),
        (3, 1),
        (1, 4),
    ];
    let mut transactions: Vec<_> = inputs
        .into_iter()
        .enumerate()
        .map(|(index, (account, nonce))| signed_transfer(account, nonce, 841, index as u64))
        .collect();
    let original: Vec<_> = transactions.iter().map(|tx| tx.hash).collect();
    order_finalized_transactions(&mut transactions).unwrap();
    assert_eq!(
        transactions.iter().map(|tx| tx.hash).collect::<Vec<_>>(),
        [2, 4, 1, 6, 3, 5, 0, 7].map(|i| original[i])
    );
}

#[test]
fn previous_batch_reuses_only_exact_transactions_on_the_same_parent() -> Result<()> {
    let primary = signed_transfer(1, 2, 841, 10);
    let earlier = signed_transfer(1, 1, 841, 10);
    let competing = signed_transfer(2, 1, 841, 20);
    let base = context();
    let from_sources =
        |members: &[&LegacyTransactionEnvelope],
         ctx: &PbftExecutionContext,
         prior: Option<&VerifiedBatch>,
         admitted: Option<&crate::transaction::admission::AdmittedTransactions>| {
            let hashes = members.iter().map(|tx| tx.hash).collect::<Vec<_>>();
            let dag = vec![signed_dag(&hashes, 1)];
            let lookups = members
                .iter()
                .map(|tx| PbftExecutionTransactionLookup::Included {
                    hash: tx.hash,
                    rlp: tx.rlp.clone(),
                })
                .collect();
            PbftExecutionSnapshot::new_with_sources(
                signed_block(&dag),
                dag,
                lookups,
                vec![],
                ctx,
                limits(),
                SignedSources {
                    previous: prior,
                    admitted,
                },
            )
        };
    let make =
        |members: &[&LegacyTransactionEnvelope],
         ctx: &PbftExecutionContext,
         prior: Option<&VerifiedBatch>| from_sources(members, ctx, prior, None);
    let admitted = crate::transaction::admission::AdmittedTransactions::default();
    for tx in [&primary, &signed_transaction_for_chain(1, 842)] {
        admitted.remember(
            crate::transaction::admission::SignedAdmission::decode(tx.rlp.clone())?
                .1
                .unwrap(),
        );
    }
    let cold = make(&[&primary, &earlier], &base, None)?;
    assert_eq!(cold.transactions()[0].hash, earlier.hash);
    let request = PbftExecutionRequest::new(Arc::new(cold), base.clone())?;
    let cache = PreviousTransactions::default();
    assert!(cache.load().is_none());
    cache.replace(VerifiedBatch::from_request(&request));
    let batch = cache.load().unwrap();
    assert_eq!(batch.index(&base).len(), 2);

    let mut certified = base.facts.clone();
    certified.owner_generation += 1;
    certified.system_policy_digest[0] ^= 1;
    let certified = PbftExecutionContext::new(certified)?;
    assert_eq!(batch.index(&certified).len(), 2);
    for members in [
        [&primary, &earlier],
        [&earlier, &primary],
        [&competing, &primary],
    ] {
        for ctx in [&base, &certified] {
            let warm = make(&members, ctx, Some(&batch))?;
            let expected = make(&members, ctx, None)?;
            let partial = from_sources(&members, ctx, None, Some(&admitted))?;
            assert_eq!(partial.digest(), expected.digest());
            assert_eq!(partial.transactions(), expected.transactions());
            assert_eq!(warm.digest(), expected.digest());
            assert_eq!(warm.transactions(), expected.transactions());
        }
    }
    let mut forged = primary.clone();
    forged.rlp = competing.rlp.clone();
    let mut invalid = primary.clone();
    let mut raw = RlpStream::new_list(9);
    let fields = Rlp::new(&primary.rlp);
    for i in 0..7 {
        raw.append_raw(fields.at(i)?.as_raw(), 1);
    }
    raw.append(&0_u8).append(&1_u8);
    invalid.rlp = raw.out().to_vec();
    invalid.hash = H256(hash(&invalid.rlp));
    for tx in [&forged, &invalid, &signed_transaction_for_chain(1, 842)] {
        assert_eq!(
            from_sources(&[tx], &base, None, Some(&admitted)).unwrap_err(),
            make(&[tx], &base, None).unwrap_err()
        );
        assert_eq!(
            make(&[tx], &base, Some(&batch)).unwrap_err(),
            make(&[tx], &base, None).unwrap_err()
        );
    }
    for variation in 0..5 {
        let mut changed = base.facts.clone();
        match variation {
            0 => changed.previous_pbft_hash[0] ^= 1,
            1 => changed.prior.state_root[0] ^= 1,
            2 => changed.state_api_epoch += 1,
            3 => changed.concrete_generation += 1,
            _ => changed.schedule.chain_id += 1,
        }
        let changed = PbftExecutionContext::new(changed)?;
        assert!(batch.index(&changed).is_empty());
        if variation == 0 || variation == 4 {
            assert!(make(&[&primary], &changed, Some(&batch)).is_err());
        }
    }
    let retry = make(&[&primary, &earlier], &base, Some(&batch))?;
    assert_eq!(retry.digest(), request.snapshot().digest());
    cache.replace(None);
    assert!(cache.load().is_none());
    Ok(())
}

#[test]
fn retained_transaction_budget_includes_capacity() -> Result<()> {
    let tx = signed_transaction(1);
    let dag = vec![signed_dag(&[tx.hash], 1)];
    let lookups = vec![PbftExecutionTransactionLookup::Included {
        hash: tx.hash,
        rlp: tx.rlp,
    }];
    let mut snapshot = PbftExecutionSnapshot::new(
        signed_block(&dag),
        dag,
        lookups,
        vec![],
        &context(),
        limits(),
    )?;
    Arc::make_mut(&mut snapshot.transactions)[0]
        .data
        .reserve(16 * 1024 * 1024);
    let request = PbftExecutionRequest::new(Arc::new(snapshot), context())?;
    assert!(VerifiedBatch::from_request(&request).is_none());
    Ok(())
}
