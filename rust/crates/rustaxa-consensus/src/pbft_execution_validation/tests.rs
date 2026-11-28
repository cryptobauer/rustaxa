use super::*;
use ethereum_types::U256;
use k256::ecdsa::SigningKey;

fn address(key: &SigningKey) -> [u8; 20] {
    hash(&key.verifying_key().to_encoded_point(false).as_bytes()[1..])[12..]
        .try_into()
        .unwrap()
}

fn context() -> PbftExecutionContext {
    PbftExecutionContext::new(PbftExecutionContextFacts {
        schedule: PbftExecutionSchedule::new(841, [1; 32], [2; 32], Some(10.into())),
        period: 10.into(),
        previous_pbft_hash: [7; 32],
        prior: ConcreteStateIdentity {
            period: 9.into(),
            state_root: [3; 32],
        },
        native_prior_digest: [4; 32],
        delayed: ConcreteStateIdentity {
            period: 8.into(),
            state_root: [5; 32],
        },
        concrete_provenance_digest: [6; 32],
        concrete_generation: 9,
        owner_generation: 1,
        state_api_epoch: 11,
        instruction_phase: PbftInstructionPhase::Ficus,
        cornus: true,
        author: address(&SigningKey::from_slice(&[1; 32]).unwrap()),
        timestamp: 100,
        gas_limit: 1_000_000,
        system_policy_digest: [8; 32],
    })
    .unwrap()
}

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
    let (sig, recovery) = key
        .sign_prehash_recoverable(&hash(&unsigned.out()))
        .unwrap();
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

fn signed_dag(transactions: &[H256], level: u64) -> DagSyncBlockRlp {
    let key = SigningKey::from_slice(&[1; 32]).unwrap();
    let mut block = DagBlock {
        pivot: H256::zero(),
        level,
        timestamp: 90,
        vdf: vec![],
        tips: vec![],
        transactions: transactions.to_vec(),
        signature: [0; 65],
        gas_estimation: 200_000,
    };
    let (signature, recovery) = key
        .sign_prehash_recoverable(block.signing_hash().as_bytes())
        .unwrap();
    block.signature[..64].copy_from_slice(&signature.to_bytes());
    block.signature[64] = recovery.to_byte();
    let mut raw = RlpStream::new_list(8);
    raw.append(&block.pivot)
        .append(&level)
        .append(&block.timestamp)
        .append(&block.vdf)
        .append_list(&block.tips)
        .append_list(&block.transactions)
        .append(&block.signature.as_slice())
        .append(&block.gas_estimation);
    let block_rlp = raw.out().to_vec();
    DagSyncBlockRlp {
        hash: H256(hash(&block_rlp)),
        block_rlp,
    }
}

fn signed_block(dag: &[DagSyncBlockRlp]) -> Vec<u8> {
    let order_hash = if dag.is_empty() {
        H256::zero()
    } else {
        let mut order = RlpStream::new_list(1);
        order.begin_list(dag.len());
        for block in dag {
            order.append(&block.hash.0.as_slice());
        }
        H256(hash(&order.out()))
    };
    let fields = |out: &mut RlpStream| {
        out.append(&H256([7; 32]))
            .append(&dag.last().map_or(H256::zero(), |block| block.hash))
            .append(&order_hash)
            .append(&H256([9; 32]))
            .append(&10_u64)
            .append(&100_u64)
            .begin_list(0);
    };
    let mut unsigned = RlpStream::new_list(7);
    fields(&mut unsigned);
    let key = SigningKey::from_slice(&[1; 32]).unwrap();
    let (signature, recovery) = key
        .sign_prehash_recoverable(&hash(&unsigned.out()))
        .unwrap();
    let mut signature = signature.to_bytes().to_vec();
    signature.push(recovery.to_byte());
    let mut signed = RlpStream::new_list(8);
    fields(&mut signed);
    signed.append(&signature);
    signed.out().to_vec()
}

fn limits() -> PbftExecutionInputLimits {
    PbftExecutionInputLimits {
        maximum_bytes: 1_048_576,
        maximum_transactions: 100,
        maximum_dag_blocks: 100,
    }
}
fn empty_request() -> Arc<PbftExecutionRequest> {
    let context = context();
    let snapshot = PbftExecutionSnapshot::new(
        signed_block(&[]),
        vec![],
        vec![],
        vec![],
        &context,
        limits(),
    )
    .unwrap();
    Arc::new(PbftExecutionRequest::new(Arc::new(snapshot), context).unwrap())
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
    for line in include_str!("../../tests/fixtures/finalization_order/signed-inputs.txt").lines() {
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
