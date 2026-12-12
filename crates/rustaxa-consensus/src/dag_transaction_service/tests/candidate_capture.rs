//! Checks stable candidate snapshots, limits, period and gas enforcement, and hydration.

use super::*;

#[test]
fn pbft_execution_inputs_null_pivot_captures_empty_inputs() -> Result<()> {
    let f = InputFixture::new()?;
    let raw = f.candidate(H256::zero())?;
    let input = f.ready(&raw)?;
    assert!(input.dag_blocks().is_empty());
    assert!(input.lookups().is_empty());
    f.finish()
}

#[test]
fn pbft_execution_inputs_capture_survives_later_owner_changes() -> Result<()> {
    let f = InputFixture::new()?;
    let a = InputFixture::tx(0x5a);
    let hash = f.include(&a)?;
    let block = f.block(service_config().dag.genesis_hash, 1, &[hash])?;
    let raw = f.candidate(block)?;
    let inputs = f.ready(&raw)?;
    let heads = (
        inputs.captured_heads().0.to_vec(),
        inputs.captured_heads().1.to_vec(),
    );
    f.root
        .lock_transaction()?
        .sidecar
        .remove_non_finalized(hash);
    f.storage.transaction().write(hash, &a)?;
    assert!(matches!(
        f.capture(&raw, InputFixture::limits())?,
        crate::pbft_execution_inputs::PbftInputCapture::Unavailable(_)
    ));
    assert_eq!(inputs.block_rlp(), raw);
    assert!(
        matches!(&inputs.lookups()[0],crate::pbft_execution_validation::PbftExecutionTransactionLookup::Included{rlp,..} if *rlp==a)
    );
    assert_eq!(
        inputs.captured_heads(),
        (heads.0.as_slice(), heads.1.as_slice())
    );
    f.finish()
}

#[test]
fn pbft_execution_inputs_limits_and_corrupt_dag_fail_without_effects() -> Result<()> {
    use crate::pbft_execution_inputs::{PbftInputCapture as C, PbftInputUnavailable as U};
    let f = InputFixture::new()?;
    let a = InputFixture::tx(0x5b);
    let hash = f.include(&a)?;
    let block = f.block(service_config().dag.genesis_hash, 1, &[hash])?;
    let raw = f.candidate(block)?;
    for kind in 0..3 {
        let mut limits = InputFixture::limits();
        match kind {
            0 => limits.maximum_bytes = 0,
            1 => limits.maximum_dag_blocks = 0,
            _ => limits.maximum_transactions = 0,
        };
        assert!(matches!(
            f.capture(&raw, limits)?,
            C::Unavailable(U::LocalLimit)
        ));
    }
    f.raw_put(
        rustaxa_storage::Column::DagBlocks,
        block.as_bytes(),
        &[0x80],
    )?;
    assert!(f.capture(&raw, InputFixture::limits()).is_err());
    f.finish()
}

#[test]
fn pbft_candidate_payload_enforces_period_anchor_and_u256_gas() -> Result<()> {
    let path = unique_temp_dir("rustaxa_consensus_pbft_candidate_payload");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let root = DagTransactionService::restore(storage.clone(), service_config())?;
    let genesis = service_config().dag.genesis_hash;
    let block_rlp = composed_add_block_rlp_with_gas(genesis, 1, &[], u64::MAX);
    let block = dag_manager_block_from_rlp(&block_rlp)?;
    root.lock_dag()?.state.add_block(block.clone())?;
    save_dag_block_to_storage(storage.as_ref(), block.hash, 1, 0, &block_rlp)?;

    assert!(
        root.prepare_pbft_candidate_payload(2, block.hash)?
            .is_none()
    );
    assert!(root.prepare_pbft_candidate_payload(1, genesis)?.is_none());
    let prepared = root
        .prepare_pbft_candidate_payload(1, block.hash)?
        .expect("live next-period anchor should prepare");
    assert_eq!(prepared.payload.period, 1);
    assert_eq!(prepared.payload.storage.blocks.len(), 1);
    assert_eq!(prepared.payload.storage.blocks[0].hash, block.hash);
    assert!(prepared.payload.storage.transactions.is_empty());
    assert_eq!(prepared.total_gas, U256::from(u64::MAX));

    drop(root);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn pbft_candidate_payload_defers_and_hydrates_live_sidecar_only() -> Result<()> {
    let path = unique_temp_dir("rustaxa_consensus_pbft_candidate_transaction_sources");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let root = DagTransactionService::restore(storage.clone(), service_config())?;
    let genesis = service_config().dag.genesis_hash;

    let queue_envelope = insert_pack_transaction(
        &root,
        &SigningKey::from_slice(&[0x41; 32]).expect("queue signing key"),
    )?;
    let pending_hash = H256::repeat_byte(0x52);
    let pending_rlp = vec![0xa7, 0x01];
    storage.transaction().write(pending_hash, &pending_rlp)?;
    let finalized_hash = H256::repeat_byte(0x53);
    storage
        .transaction()
        .write_location(finalized_hash, 1, 0, true)?;
    storage
        .transaction()
        .write_system(finalized_hash, &[0xa7, 0x02])?;
    let missing_hash = H256::repeat_byte(0x54);
    let sidecar_rlp = signed_legacy_transaction_rlp(
        &SigningKey::from_slice(&[0x42; 32]).expect("sidecar signing key"),
    );
    let sidecar_hash = keccak256(&sidecar_rlp);
    let transaction_hashes = [
        queue_envelope.hash,
        pending_hash,
        sidecar_hash,
        finalized_hash,
        missing_hash,
        sidecar_hash,
    ];
    let block_rlp = composed_add_block_rlp_with_gas(genesis, 1, &transaction_hashes, 10);
    let block = dag_manager_block_from_rlp(&block_rlp)?;
    root.lock_dag()?.state.add_block(block.clone())?;
    save_dag_block_to_storage(storage.as_ref(), block.hash, 1, 0, &block_rlp)?;

    let prepared = root
        .prepare_pbft_candidate_payload(1, block.hash)?
        .expect("candidate payload");
    assert!(prepared.payload.storage.transactions.is_empty());

    root.lock_transaction()?
        .sidecar
        .insert_non_finalized(sidecar_hash, sidecar_rlp.clone())?;
    let hydrated = root.hydrate_pbft_candidate_transactions(prepared.payload)?;
    assert_eq!(hydrated.storage.transactions.len(), 1);
    assert_eq!(hydrated.storage.transactions[0].hash, sidecar_hash);
    assert_eq!(hydrated.storage.transactions[0].tx_rlp, sidecar_rlp);
    assert!(hydrated.storage.transactions[0].found);
    assert!(!hydrated.storage.transactions[0].finalized);

    drop(root);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn pbft_execution_inputs_report_local_and_sync_limits() -> Result<()> {
    use crate::pbft_execution_inputs::{PbftInputCapture as C, PbftInputUnavailable as U};
    use rustaxa_types::validator_signals::{configure_capture, write_capture};

    let f = InputFixture::new()?;
    let tx = InputFixture::tx(0x5c);
    let hash = f.include(&tx)?;
    let block = f.block(service_config().dag.genesis_hash, 1, &[hash])?;
    let raw = f.candidate(block)?;
    let inputs = f.ready(&raw)?;
    let (head, header) = inputs.captured_heads();
    let dag = &inputs.dag_blocks()[0].block_rlp;
    let used = raw.len() + head.len() + header.len() + dag.len();
    let mut period = RlpStream::new_list(4);
    period.append_raw(&raw, 1).begin_list(0).begin_list(3);
    period.begin_list(1).append(&hash);
    period.begin_list(1).begin_list(1).append(&0_u32);
    period.begin_list(1).begin_list(7);
    for field in [0, 1, 2, 3, 4, 6, 7] {
        period.append_raw(rlp::Rlp::new(dag).at(field)?.as_raw(), 1);
    }
    period.begin_list(1).append_raw(&tx, 1);
    let period = period.out();
    let capture = |sync: bool, limits| {
        if sync {
            f.root
                .snapshot_synced_pbft_execution_inputs(&raw, &period, limits)
        } else {
            f.capture(&raw, limits)
        }
    };
    configure_capture();
    let identity = format!("period=2 candidate={:x} dag_blocks=1", keccak256(&raw));
    let check = |sync, limits, expected: &str| -> Result<()> {
        let source = if sync {
            "source=sync "
        } else {
            "source=local "
        };
        // Capture can drop an event if another thread holds its history lock.
        for _ in 0..8 {
            assert!(matches!(
                capture(sync, limits)?,
                C::Unavailable(U::LocalLimit)
            ));
            if write_capture().unwrap().lines().any(|line| {
                line.contains("component=pbft stage=input_local_limit")
                    && line.contains(source)
                    && line.contains(&identity)
                    && line.contains(expected)
            }) {
                return Ok(());
            }
        }
        anyhow::bail!("Missing PBFT input limit event for {expected}")
    };
    for (sync, site) in [
        (false, "sidecar_transaction"),
        (true, "supplied_transaction"),
    ] {
        let mut limits = InputFixture::limits();
        limits.maximum_bytes = (used + tx.len()) as u64;
        assert!(matches!(capture(sync, limits)?, C::Ready(_)));
        limits.maximum_bytes -= 1;
        check(
            sync,
            limits,
            &format!(
                "budget=input_bytes site={site} used={used} requested={} cap={} used_bytes={used} {identity} unique_hashes=1",
                tx.len(),
                limits.maximum_bytes
            ),
        )?;
        limits.maximum_transactions = 0;
        let site = if sync {
            "supplied_order"
        } else {
            "unique_hashes"
        };
        check(
            sync,
            limits,
            &format!("budget=transactions site={site} used=0 requested=1 cap=0"),
        )?;
        limits.maximum_dag_blocks = 0;
        check(
            sync,
            limits,
            "budget=dag_blocks site=dag_order used=0 requested=1 cap=0",
        )?;
    }
    f.storage.transaction().write_location(hash, 1, 0, false)?;
    f.raw_put(
        rustaxa_storage::Column::PeriodData,
        &1_u64.to_le_bytes(),
        &InputFixture::period_data(std::slice::from_ref(&tx)),
    )?;
    let mut limits = InputFixture::limits();
    limits.maximum_bytes = used as u64;
    check(
        false,
        limits,
        "budget=input_bytes site=transaction_location",
    )?;
    limits.maximum_bytes += tx.len() as u64;
    check(false, limits, "budget=input_bytes site=finalized_payload")?;
    f.finish()
}
