//! Checks canonical candidate rows, limits and retained transactions.

use super::*;

#[test]
fn overlapping_signed_dag_candidates_capture_distinct_period_two_inputs() -> Result<()> {
    use crate::pbft_execution_validation::PbftExecutionTransactionLookup as Lookup;
    use std::collections::HashSet;

    let fixture = InputFixture::new()?;
    let prior = InputFixture::tx_with_nonce(0x61, 0)?;
    let fresh = [0x62, 0x63, 0x64]
        .map(|seed| InputFixture::tx_with_nonce(seed, 0))
        .into_iter()
        .collect::<Result<Vec<_>>>()?;
    let prior_hash = fixture.include(&prior)?;
    let fresh_hashes = fresh
        .iter()
        .map(|raw| fixture.include(raw))
        .collect::<Result<Vec<_>>>()?;
    fixture
        .storage
        .transaction()
        .write_location(prior_hash, 1, 0, false)?;
    fixture.raw_put(
        rustaxa_storage::Column::PeriodData,
        &1_u64.to_le_bytes(),
        &InputFixture::period_data(std::slice::from_ref(&prior)),
    )?;

    let genesis = service_config().dag.genesis_hash;
    let first = fixture.block(genesis, 1, &[prior_hash, fresh_hashes[0]])?;
    let sibling = fixture.block(genesis, 1, &[fresh_hashes[0], fresh_hashes[1]])?;
    let child = fixture.block_with_tips(first, &[sibling], 2, &[fresh_hashes[2]])?;
    let expected_order = if first < sibling {
        vec![sibling, first, child]
    } else {
        vec![first, sibling, child]
    };
    assert_eq!(
        fixture.root.lock_dag()?.state.compute_order(child),
        Some(expected_order.clone())
    );

    let planned = fixture
        .root
        .prepare_pbft_proposal_blocks(2, child, 4, 4)?
        .context("signed overlap proposal order")?;
    assert_eq!(
        planned
            .blocks
            .iter()
            .map(|block| block.hash)
            .collect::<Vec<_>>(),
        expected_order
    );
    assert_eq!((planned.hash_prefix, planned.extended_prefix), (3, 3));

    let candidate = fixture.ready(&fixture.candidate(child)?)?;
    let mut seen = HashSet::new();
    let expected_hashes = expected_order
        .iter()
        .flat_map(|block| {
            if *block == first {
                vec![prior_hash, fresh_hashes[0]]
            } else if *block == sibling {
                vec![fresh_hashes[0], fresh_hashes[1]]
            } else {
                vec![fresh_hashes[2]]
            }
        })
        .filter(|hash| seen.insert(*hash))
        .collect::<Vec<_>>();
    assert_eq!(expected_hashes.len(), 4);
    assert_eq!(candidate.lookups().len(), 4);
    for (lookup, hash) in candidate.lookups().iter().zip(&expected_hashes) {
        match lookup {
            Lookup::Finalized {
                hash: found,
                period,
                ..
            } if *hash == prior_hash => {
                assert_eq!(found, hash);
                assert_eq!(period.as_u64(), 1);
            }
            Lookup::Included { hash: found, rlp } => {
                assert_eq!(found, hash);
                let index = fresh_hashes.iter().position(|item| item == hash).unwrap();
                assert_eq!(rlp, &fresh[index]);
            }
            other => panic!("unexpected signed overlap lookup: {other:?}"),
        }
    }
    assert_eq!(candidate.finalized_payloads(), &[(prior_hash, prior)]);
    assert_eq!(
        candidate
            .lookups()
            .iter()
            .filter(|lookup| matches!(lookup, Lookup::Included { .. }))
            .count(),
        3
    );
    for (anchor, expected) in [
        (first, [prior_hash, fresh_hashes[0]]),
        (sibling, [fresh_hashes[0], fresh_hashes[1]]),
    ] {
        let inputs = fixture.ready(&fixture.candidate(anchor)?)?;
        let observed = inputs
            .lookups()
            .iter()
            .map(|lookup| match lookup {
                Lookup::Included { hash, .. }
                | Lookup::Finalized { hash, .. }
                | Lookup::Missing { hash } => *hash,
            })
            .collect::<Vec<_>>();
        assert_eq!(observed, expected.to_vec());
    }
    fixture.finish()
}

#[test]
fn pbft_execution_inputs_ordered_dag_and_first_occurrence() -> Result<()> {
    use crate::pbft_execution_validation::PbftExecutionTransactionLookup as L;
    let f = InputFixture::new()?;
    let a = InputFixture::tx(0x51);
    let b = InputFixture::tx(0x52);
    let ah = f.include(&a)?;
    let bh = f.include(&b)?;
    let first = f.block(service_config().dag.genesis_hash, 1, &[ah, bh, ah])?;
    let last = f.block(first, 2, &[bh, ah])?;
    let raw = f.candidate(last)?;
    let inputs = f.ready(&raw)?;
    assert_eq!(inputs.block_rlp(), raw);
    assert_eq!(
        inputs
            .dag_blocks()
            .iter()
            .map(|b| b.hash)
            .collect::<Vec<_>>(),
        vec![first, last]
    );
    assert_eq!(
        inputs.lookups(),
        &[
            L::Included { hash: ah, rlp: a },
            L::Included { hash: bh, rlp: b }
        ]
    );
    assert_eq!(inputs.prior().period.as_u64(), 1);
    assert_eq!(inputs.prior().state_root, [0x31; 32]);
    assert!(inputs.finalized_payloads().is_empty());
    assert!(!inputs.captured_heads().0.is_empty());
    f.finish()
}

#[test]
fn pbft_execution_inputs_durable_prior_exclusion_wins_over_sidecar() -> Result<()> {
    use crate::pbft_execution_validation::PbftExecutionTransactionLookup as L;
    let f = InputFixture::new()?;
    let a = InputFixture::tx(0x53);
    let hash = f.include(&a)?;
    f.root
        .lock_transaction()?
        .sidecar
        .insert_non_finalized(hash, vec![0x80])?;
    f.storage.transaction().write_location(hash, 1, 0, false)?;
    f.raw_put(
        rustaxa_storage::Column::PeriodData,
        &1_u64.to_le_bytes(),
        &InputFixture::period_data(std::slice::from_ref(&a)),
    )?;
    let mut system = RlpStream::new_list(9);
    system
        .append(&1_u64)
        .append(&0_u8)
        .append(&1_000_000_u64)
        .append(&H160::repeat_byte(0xfe))
        .append(&0_u8)
        .append(&Vec::<u8>::new())
        .append(&0_u8)
        .append(&0_u8)
        .append(&0_u8);
    let system = system.out().to_vec();
    let system_hash = keccak256(&system);
    f.storage
        .transaction()
        .write_location(system_hash, 1, 1, true)?;
    f.storage.transaction().write_system(system_hash, &system)?;
    let mut hashes = RlpStream::new_list(1);
    hashes.append(&system_hash);
    f.storage
        .transaction()
        .write_period_system_hashes(1, &hashes.out())?;
    let block = f.block(
        service_config().dag.genesis_hash,
        1,
        &[hash, system_hash, hash],
    )?;
    let inputs = f.ready(&f.candidate(block)?)?;
    assert_eq!(inputs.lookups().len(), 2);
    assert!(
        matches!(&inputs.lookups()[0],L::Finalized{hash:h,period,..} if *h==hash&&period.as_u64()==1)
    );
    assert!(matches!(&inputs.lookups()[1],L::Finalized{hash:h,..} if *h==system_hash));
    assert_eq!(
        inputs.finalized_payloads(),
        &[(hash, a), (system_hash, system)]
    );
    f.finish()
}

#[test]
fn pbft_execution_inputs_missing_is_unavailable() -> Result<()> {
    let f = InputFixture::new()?;
    let hash = H256::repeat_byte(0x61);
    let block = f.block(service_config().dag.genesis_hash, 1, &[hash])?;
    assert!(
        matches!(f.capture(&f.candidate(block)?,InputFixture::limits())?,crate::pbft_execution_inputs::PbftInputCapture::Unavailable(crate::pbft_execution_inputs::PbftInputUnavailable::MissingTransaction(h)) if h==hash)
    );
    f.finish()
}

#[test]
fn pbft_execution_inputs_queue_only_is_unavailable() -> Result<()> {
    let f = InputFixture::new()?;
    let tx = insert_pack_transaction(&f.root, &SigningKey::from_slice(&[0x54; 32]).unwrap())?;
    let block = f.block(service_config().dag.genesis_hash, 1, &[tx.hash])?;
    assert!(
        matches!(f.capture(&f.candidate(block)?,InputFixture::limits())?,crate::pbft_execution_inputs::PbftInputCapture::Unavailable(crate::pbft_execution_inputs::PbftInputUnavailable::MissingTransaction(h)) if h==tx.hash)
    );
    f.finish()
}

#[test]
fn pbft_execution_inputs_pending_only_is_unavailable() -> Result<()> {
    let f = InputFixture::new()?;
    let a = InputFixture::tx(0x55);
    let hash = keccak256(&a);
    f.storage.transaction().write(hash, &a)?;
    let block = f.block(service_config().dag.genesis_hash, 1, &[hash])?;
    assert!(
        matches!(f.capture(&f.candidate(block)?,InputFixture::limits())?,crate::pbft_execution_inputs::PbftInputCapture::Unavailable(crate::pbft_execution_inputs::PbftInputUnavailable::MissingTransaction(h)) if h==hash)
    );
    f.finish()
}

#[test]
fn pbft_execution_inputs_recent_sidecar_without_durable_location_is_unavailable() -> Result<()> {
    let f = InputFixture::new()?;
    let a = InputFixture::tx(0x56);
    let hash = keccak256(&a);
    f.root
        .lock_transaction()?
        .sidecar
        .insert_recently_finalized(1, hash, a)?;
    let block = f.block(service_config().dag.genesis_hash, 1, &[hash])?;
    assert!(
        matches!(f.capture(&f.candidate(block)?,InputFixture::limits())?,crate::pbft_execution_inputs::PbftInputCapture::Unavailable(crate::pbft_execution_inputs::PbftInputUnavailable::MissingTransaction(h)) if h==hash)
    );
    f.finish()
}

#[test]
fn pbft_execution_inputs_future_location_is_unavailable() -> Result<()> {
    let f = InputFixture::new()?;
    let a = InputFixture::tx(0x57);
    let hash = f.include(&a)?;
    f.storage.transaction().write_location(hash, 2, 0, false)?;
    let block = f.block(service_config().dag.genesis_hash, 1, &[hash])?;
    assert!(
        matches!(f.capture(&f.candidate(block)?,InputFixture::limits())?,crate::pbft_execution_inputs::PbftInputCapture::Unavailable(crate::pbft_execution_inputs::PbftInputUnavailable::FutureLocation(h)) if h==hash)
    );
    f.finish()
}

#[test]
fn pbft_execution_inputs_bad_location_is_operational_error() -> Result<()> {
    let f = InputFixture::new()?;
    let a = InputFixture::tx(0x58);
    let hash = f.include(&a)?;
    let block = f.block(service_config().dag.genesis_hash, 1, &[hash])?;
    let raw = f.candidate(block)?;
    f.raw_put(rustaxa_storage::Column::TrxPeriod, hash.as_bytes(), &[0xc0])?;
    assert!(f.capture(&raw, InputFixture::limits()).is_err());
    f.raw_put(
        rustaxa_storage::Column::TrxPeriod,
        hash.as_bytes(),
        &[0xc3, 0x81, 0x01, 0x80],
    )?;
    assert!(f.capture(&raw, InputFixture::limits()).is_err());
    f.storage.transaction().write_location(hash, 1, 0, false)?;
    f.raw_put(
        rustaxa_storage::Column::PeriodData,
        &1_u64.to_le_bytes(),
        &InputFixture::period_data(&[InputFixture::tx(0x59)]),
    )?;
    assert!(f.capture(&raw, InputFixture::limits()).is_err());
    f.storage.transaction().write_location(hash, 1, 3, false)?;
    assert!(f.capture(&raw, InputFixture::limits()).is_err());
    f.finish()
}

#[test]
fn pbft_execution_inputs_head_or_pending_mismatch_is_unavailable() -> Result<()> {
    use crate::pbft_execution_inputs::PbftInputCapture as C;
    let f = InputFixture::new()?;
    let raw = f.candidate(H256::zero())?;
    f.storage
        .final_chain()
        .write_external_evm_pending_publication(
            rustaxa_storage::FinalChainExternalEvmPendingPublication {
                payload: b"pending",
            },
        )?;
    assert!(matches!(
        f.capture(&raw, InputFixture::limits())?,
        C::Unavailable(_)
    ));
    f.storage
        .final_chain()
        .delete_external_evm_pending_publication()?;
    f.raw_put(
        rustaxa_storage::Column::FinalChainMeta,
        &FinalChain::DB_META_LAST_NUMBER.to_le_bytes(),
        &0_u64.to_le_bytes(),
    )?;
    assert!(matches!(
        f.capture(&raw, InputFixture::limits())?,
        C::Unavailable(_)
    ));
    f.raw_put(
        rustaxa_storage::Column::FinalChainMeta,
        &FinalChain::DB_META_LAST_NUMBER.to_le_bytes(),
        &1_u64.to_le_bytes(),
    )?;
    f.root.lock_dag()?.state.advance_empty_period(2)?;
    assert!(matches!(
        f.capture(&raw, InputFixture::limits())?,
        C::Unavailable(_)
    ));
    f.finish()
}

#[test]
fn finalized_capture_switches_periods_and_rechecks_rows_on_the_next_snapshot() -> Result<()> {
    use crate::pbft_execution_validation::PbftExecutionTransactionLookup;
    let f = InputFixture::new()?;
    let rows = [0x61, 0x62, 0x63, 0x64].map(InputFixture::tx);
    let hashes = rows.each_ref().map(|tx| keccak256(tx));
    let order = [1, 2, 0, 3];
    for (index, hash) in hashes.iter().enumerate() {
        f.storage.transaction().write_location(
            *hash,
            (index / 2) as u64,
            (index % 2) as u32,
            false,
        )?;
    }
    let write = |period: u64, txs: &[Vec<u8>]| {
        f.raw_put(
            rustaxa_storage::Column::PeriodData,
            &period.to_le_bytes(),
            &InputFixture::period_data(txs),
        )
    };
    write(0, &rows[..2])?;
    write(1, &rows[2..])?;
    let block = f.block(
        service_config().dag.genesis_hash,
        1,
        &order.map(|i| hashes[i]),
    )?;
    let candidate = f.candidate(block)?;
    let input = f.ready(&candidate)?;
    for (position, i) in order.into_iter().enumerate() {
        assert_eq!(
            input.finalized_payloads()[position],
            (hashes[i], rows[i].clone())
        );
        assert!(
            matches!(&input.lookups()[position], PbftExecutionTransactionLookup::Finalized { period, .. } if period.as_u64() == (i / 2) as u64)
        );
    }
    write(1, &rows[..2])?;
    let error = f.ready(&candidate).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("PBFT_INPUT_DURABLE_TRANSACTION_HASH_MISMATCH")
    );
    f.finish()
}
