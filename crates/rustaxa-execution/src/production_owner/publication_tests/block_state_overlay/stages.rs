//! The retained DAG bypasses admission. These samples start at proposal execution.
use super::*;
use rustaxa_consensus::{
    ProposalExecutionCheck, pbft_execution_validation::PbftExecutionValidation,
};
use rustaxa_evm::contracts::{CodeExecutionStatus, TransactionExecutionResult};
use rustaxa_types::{keccak256, validator_signals::rpc::thread_cpu_ns};
use std::time::Instant;

fn measure<T>(stage: &str, count: u64, run: impl FnOnce() -> Result<T>) -> Result<T> {
    let cpu = thread_cpu_ns().context("thread CPU clock")?;
    let start = Instant::now();
    let output = std::hint::black_box(run()?);
    let wall = start.elapsed().as_nanos();
    let cpu = thread_cpu_ns().context("thread CPU clock")? - cpu;
    println!("STAGE {stage} transfers_{count} {count} {wall} {cpu}");
    Ok(output)
}

fn senders() -> Result<Vec<LegacyTransactionSigner>> {
    let count = std::env::var("RUSTAXA_STAGE_SENDERS")
        .unwrap_or_else(|_| "1".into())
        .parse::<u8>()?;
    ensure!((1..=128).contains(&count), "unsupported sender count");
    (0..count)
        .map(|index| {
            let mut key = [0x55; 32];
            key[0] ^= index;
            LegacyTransactionSigner::new(&key)
        })
        .collect()
}

fn fund_senders(genesis: &mut serde_json::Value, senders: &[LegacyTransactionSigner]) {
    for sender in senders.iter().skip(1) {
        let address = format!("{:#x}", sender.address());
        genesis["initial_balances"][address] = "0xde0b6b3a7640000".into();
    }
}

#[test]
#[ignore = "Initialize the closed store pair for the validator stage benchmark"]
fn stage_seed() -> Result<()> {
    let root = std::path::PathBuf::from(std::env::var("RUSTAXA_STAGE_ROOT")?);
    ensure!(!root.join("data").exists(), "stage seed already exists");
    let senders = senders()?;
    let (selected, vrf) =
        super::super::super::fixture_tests::select_fixture(&root, true, |genesis| {
            fund_senders(genesis, &senders);
        })?;
    rustaxa_consensus::production_bootstrap::prepare_disposable_native_fixture(&selected)?;
    let app = open(&Arc::new(selected), &vrf)?;
    assert_eq!(app.query_client().final_chain_last_block_number()?, 0);
    Ok(())
}

#[test]
#[ignore = "Run on a fresh copy of the closed stage seed"]
fn stage_proposal() -> Result<()> {
    let root = std::path::PathBuf::from(std::env::var("RUSTAXA_STAGE_ROOT")?);
    ensure!(root.join("data").is_dir(), "missing stage seed");
    let count = std::env::var("RUSTAXA_STAGE_COUNT")
        .unwrap_or_else(|_| "64".into())
        .parse::<u64>()?;
    ensure!((2..=25_000).contains(&count), "unsupported transfer count");
    let senders = senders()?;
    ensure!(
        count >= senders.len() as u64,
        "too few transfers for senders"
    );
    let (selected, vrf) =
        super::super::super::fixture_tests::select_fixture(&root, true, |genesis| {
            fund_senders(genesis, &senders);
        })?;
    let selected = Arc::new(selected);
    let app = open(&selected, &vrf)?;
    assert_eq!(app.query_client().final_chain_last_block_number()?, 0);
    let receivers = std::env::var("RUSTAXA_STAGE_RECEIVERS")
        .unwrap_or_else(|_| "16".into())
        .parse::<u64>()?;
    ensure!(
        (1..=128).contains(&receivers),
        "unsupported recipient count"
    );
    println!("SHAPE senders={} receivers={receivers}", senders.len());
    let tx = transfers_to(&selected, 0..count, receivers, &senders)?;
    let candidate = candidate::candidate_with_transactions(&app, &selected, vrf, tx)?;
    let block = &candidate.block;
    let bound = &app.inner.application;
    bound.integration_retain_finalization_candidate(block)?;
    let before = images(&app)?;
    let reference = measure("first_check", count, || {
        app.check_candidate_transactions(block)
    })?;
    let PbftExecutionValidation::Valid {
        executed_transactions,
        request_digest,
        results_digest,
        ref system_transactions,
    } = reference
    else {
        bail!("invalid transfer candidate")
    };
    assert_eq!(executed_transactions, count);
    assert!(system_transactions.is_empty());
    let generation = bound.with_transition_preparation(block, |context, _, _| {
        let generation = context.request().context().facts().owner_generation;
        let request = context.request();
        assert_eq!(request.digest(), request_digest);
        let ordered = request.snapshot().transactions();
        assert_eq!(ordered.len(), count as usize);
        for (actual, expected) in ordered.iter().zip(&candidate.transactions) {
            assert_eq!(&actual.rlp, expected);
        }
        println!(
            "FIXTURE {:?} {} {} {:?} {:?} {}",
            keccak256(block),
            hex::encode(request_digest),
            hex::encode(results_digest),
            context.concrete_observation().committed,
            request.context().facts().instruction_phase,
            context.credit_fees()
        );
        Ok(generation)
    })?;
    let scheduler = ProductionExecutionState::Scheduler(&app);
    assert!(
        scheduler
            .check_proposal_transactions(block, generation.wrapping_add(1))?
            .is_none()
    );
    let bad = app
        .check_candidate_transactions(&candidate.bad_order)
        .unwrap_err();
    assert!(
        bad.to_string()
            .contains("PBFT_INPUT_CANDIDATE_ORDER_MISMATCH"),
        "{bad:#}"
    );
    let first = measure("warm_scheduler", count, || {
        scheduler.check_proposal_transactions(block, generation)
    })?;
    assert!(matches!(first, Some(ProposalExecutionCheck::Checked(_))));
    drop(first);
    for _ in 0..(512 / count).clamp(1, 8) {
        let checked = measure("scheduler", count, || {
            scheduler.check_proposal_transactions(block, generation)
        })?;
        assert!(matches!(checked, Some(ProposalExecutionCheck::Checked(_))));
        let report = measure("check", count, || app.check_candidate_transactions(block))?;
        let cpu = thread_cpu_ns().context("thread CPU clock")?;
        let start = Instant::now();
        let (wall, elapsed, digest) =
            bound.with_transition_preparation(block, |context, _, _| {
                let wall = start.elapsed().as_nanos();
                let elapsed = thread_cpu_ns().context("thread CPU clock")? - cpu;
                Ok((wall, elapsed, context.request().digest()))
            })?;
        assert_eq!(digest, request_digest);
        println!("STAGE inputs transfers_{count} {count} {wall} {elapsed}");
        assert_eq!(report, reference);
    }
    assert!(images(&app)? == before);
    let prepared = measure("prepare_period", count, || app.prepare_transition(block))?;
    assert_eq!(prepared.results().count(), count as usize);
    for ((transaction, result), bytes) in prepared.results().zip(&candidate.transactions) {
        assert_eq!(transaction.hash, keccak256(bytes).0);
        assert!(
            matches!(result,TransactionExecutionResult::Executed(r) if matches!(r.status,CodeExecutionStatus::Success) && r.gas_used.as_u64()==21000 && r.logs.is_empty())
        );
    }
    let identity = prepared.next_identity();
    drop(prepared);
    let verified = prepare_scheduled(&app, block)?;
    assert_eq!(identity, verified.next_identity());
    assert_eq!(
        measure("publish", count, || app
            .publish_verified_transition(verified))?,
        identity
    );
    let statuses = vec![1; count as usize];
    let period = measure("read_before_close", count, || {
        read_period(&app, 1, &statuses)
    })?;
    println!(
        "COMMIT {:?} {:?} {:?} {}",
        identity,
        keccak256(&period.header),
        keccak256(&period.receipts.concat()),
        check_gas(&period, &vec![21_000; count as usize])?
    );
    drop(app);
    let app = measure("reopen", count, || open(&selected, &vrf))?;
    assert_eq!(
        measure("read_after_open", count, || read_period(&app, 1, &statuses))?,
        period
    );
    let query = app.query_client();
    let hashes: Vec<_> = candidate
        .transactions
        .iter()
        .map(|b| keccak256(b).0)
        .collect();
    let indices: Vec<_> = (0..64).map(|i| i * (hashes.len() - 1) / 63).collect();
    let mut replies = Vec::with_capacity(indices.len());
    measure(&format!("receipt_lookup_period_{count}"), 64, || {
        for &i in &indices {
            replies.push(query.transaction_receipt_by_hash(hashes[i])?);
        }
        Ok(())
    })?;
    for (reply, i) in replies.iter().zip(indices) {
        assert!(reply.found && reply.block_hash_found && !reply.is_system);
        assert_eq!(reply.transaction_index as usize, i);
        assert_eq!(reply.transaction_hash, hashes[i]);
        assert_eq!(reply.transaction_rlp, candidate.transactions[i]);
        assert_eq!(reply.receipt_rlp, period.receipts[i]);
    }
    let next = candidate::candidate_with_transactions(
        &app,
        &selected,
        vrf,
        transfers_to(&selected, count..count + 1, receivers, &senders)?,
    )?;
    app.inner
        .application
        .integration_retain_finalization_candidate(&next.block)?;
    let successor = app.check_candidate_transactions(&next.block)?;
    assert!(
        matches!(successor,PbftExecutionValidation::Valid{executed_transactions:1,request_digest:d,..} if d!=request_digest)
    );
    Ok(())
}

#[test]
#[ignore = "Run on a fresh copy of the closed stage seed"]
fn stage_contract() -> Result<()> {
    let root = std::path::PathBuf::from(std::env::var("RUSTAXA_STAGE_ROOT")?);
    ensure!(root.join("data").is_dir(), "missing stage seed");
    let (selected, vrf) = super::super::super::fixture_tests::select_fixture(&root, true, |_| {})?;
    let selected = Arc::new(selected);
    let app = open(&selected, &vrf)?;
    let signer = LegacyTransactionSigner::new(&[0x55; 32])?;
    let address = creation_address(signer.address());
    let creation = signed_capabilities::constructor(&STORAGE_RUNTIME);
    publish_contract_period(
        &app,
        &selected,
        vrf,
        vec![signed_capabilities::sign(&selected, 0, None, creation)?],
        1,
        &[1],
    )?;
    let calls = (1..=64)
        .map(|n| {
            let mut data = vec![0; 64];
            data[31] = 1;
            data[63] = (n % 2) as u8;
            signed_capabilities::sign(&selected, n, Some(address), data)
        })
        .collect::<Result<Vec<_>>>()?;
    let candidate = candidate::candidate_with_transactions(&app, &selected, vrf, calls)?;
    let block = &candidate.block;
    app.inner
        .application
        .integration_retain_finalization_candidate(block)?;
    let before = images(&app)?;
    let expected = app.check_candidate_transactions(block)?;
    let generation = app
        .inner
        .application
        .with_transition_preparation(block, |context, _, _| {
            Ok(context.request().context().facts().owner_generation)
        })?;
    let scheduler = ProductionExecutionState::Scheduler(&app);
    assert!(matches!(
        expected,
        PbftExecutionValidation::Valid {
            executed_transactions: 64,
            ..
        }
    ));
    for _ in 0..5 {
        let proof = measure("contract_scheduler", 64, || {
            scheduler.check_proposal_transactions(block, generation)
        })?;
        assert!(matches!(proof, Some(ProposalExecutionCheck::Checked(_))));
        let actual = measure("contract_check", 64, || {
            app.check_candidate_transactions(block)
        })?;
        assert_eq!(actual, expected);
    }
    assert!(images(&app)? == before);
    let prepared = measure("contract_prepare", 64, || app.prepare_transition(block))?;
    let gas: Vec<_> = prepared
        .results()
        .map(|(_, result)| crate::result_codec::gas_used(result))
        .collect();
    assert_eq!(gas.len(), 64);
    let identity = prepared.next_identity();
    drop(prepared);
    let verified = prepare_scheduled(&app, block)?;
    assert_eq!(verified.next_identity(), identity);
    assert_eq!(
        measure("contract_publish", 64, || app
            .publish_verified_transition(verified))?,
        identity
    );
    check_storage(&app, address, 2, 32)?;
    let statuses: Vec<_> = (0..64).map(|i| i % 2).collect();
    let period = read_period(&app, 2, &statuses)?;
    check_gas(&period, &gas)?;
    let PbftExecutionValidation::Valid {
        request_digest,
        results_digest,
        ..
    } = expected
    else {
        unreachable!()
    };
    println!(
        "FIXTURE {:?} {} {}",
        keccak256(block),
        hex::encode(request_digest),
        hex::encode(results_digest)
    );
    println!(
        "COMMIT {:?} {:?} {:?} {:?}",
        identity,
        keccak256(&period.header),
        keccak256(&period.receipts.concat()),
        gas
    );
    drop(app);
    let reopened = open(&selected, &vrf)?;
    assert_eq!(read_period(&reopened, 2, &statuses)?, period);
    check_storage(&reopened, address, 2, 32)?;
    Ok(())
}

fn check_gas(period: &PublishedPeriod, gas: &[u64]) -> Result<u64> {
    assert_eq!(period.receipts.len(), gas.len());
    let mut total = 0;
    for (receipt, used) in period.receipts.iter().zip(gas) {
        let row = rlp::Rlp::new(receipt);
        total += *used;
        assert_eq!(row.val_at::<u64>(1)?, *used);
        assert_eq!(row.val_at::<u64>(2)?, total);
        assert_eq!(row.at(3)?.item_count()?, 0);
    }
    assert_eq!(rlp::Rlp::new(&period.header).val_at::<u64>(9)?, total);
    Ok(total)
}

mod reads;
