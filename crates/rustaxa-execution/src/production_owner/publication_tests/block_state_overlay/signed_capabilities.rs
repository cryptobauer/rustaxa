//! Compares signed capability fixtures through the certified publication owner.

use super::*;
use crate::production_owner::fixture_tests::select_fixture;
use rustaxa_consensus::consensus_query_api::TransactionReceiptView;

#[derive(Debug, PartialEq, Eq)]
struct PeriodEvidence {
    pbft_hash: [u8; 32],
    final_chain_hash: [u8; 32],
    header: Vec<u8>,
    receipts: Vec<TransactionReceiptView>,
}

#[test]
fn v2_publishes_inner_rollback_with_surviving_outer_writes() -> Result<()> {
    compare_signed_runs(check_inner_rollback)
}

#[test]
fn v2_publishes_storage_backed_destruction_and_recreation() -> Result<()> {
    compare_signed_runs(check_destruction_and_recreation)
}

#[test]
fn v2_publishes_planned_bridge_system_transaction() -> Result<()> {
    compare_signed_runs(check_system_transaction)
}

fn compare_signed_runs(check: fn() -> Result<Vec<PeriodEvidence>>) -> Result<()> {
    let reference = with_test_execution("v1", check)?;
    assert_eq!(check()?, reference);
    Ok(())
}

pub(super) fn sign(
    selected: &rustaxa_config::SelectedProductionConfig,
    nonce: u64,
    receiver: Option<[u8; 20]>,
    data: Vec<u8>,
) -> Result<Vec<u8>> {
    LegacyTransactionSigner::new(&[0x55; 32])?.sign(&LegacyTransactionInput {
        nonce: nonce.into(),
        receiver: receiver.map(H160),
        data,
        gas_price: selected.transaction_min_gas_price().max(1).into(),
        gas: 350_000,
        value: Default::default(),
        chain_id: selected.bootstrap().pbft_config.chain_id,
    })
}

pub(super) fn constructor(runtime: &[u8]) -> Vec<u8> {
    let size = u8::try_from(runtime.len()).expect("fixture runtime fits PUSH1");
    let mut creation = vec![
        0x60, size, 0x60, 0x0c, 0x60, 0x00, 0x39, 0x60, size, 0x60, 0x00, 0xf3,
    ];
    creation.extend_from_slice(runtime);
    creation
}

fn contract_address(nonce: u64) -> Result<[u8; 20]> {
    let sender = LegacyTransactionSigner::new(&[0x55; 32])?.address();
    let mut input = rlp::RlpStream::new_list(2);
    input.append(&sender).append(&nonce);
    Ok(rustaxa_types::keccak256(&input.out()).0[12..].try_into()?)
}

fn publish(
    application: &ProductionApplication,
    selected: &rustaxa_config::SelectedProductionConfig,
    vrf: [u8; 64],
    input: Vec<Vec<u8>>,
    period: u64,
    system_count: usize,
) -> Result<PeriodEvidence> {
    let regular_hashes: Vec<_> = input
        .iter()
        .map(|raw| rustaxa_types::keccak256(raw).0)
        .collect();
    publish_contract_period(
        application,
        selected,
        vrf,
        input,
        period,
        &vec![1; regular_hashes.len()],
    )?;
    let evidence = period_evidence(application, period)?;
    assert_eq!(
        evidence.receipts.len(),
        regular_hashes.len() + system_count,
        "ordered receipt count for period {period}"
    );
    for (index, receipt) in evidence.receipts.iter().enumerate() {
        assert_eq!(receipt.transaction_index as usize, index);
        assert_eq!(receipt.block_hash, evidence.final_chain_hash);
        assert_eq!(receipt.is_system, index >= regular_hashes.len());
        if let Some(hash) = regular_hashes.get(index) {
            assert_eq!(&receipt.transaction_hash, hash);
        }
        let raw = rlp::Rlp::new(&receipt.receipt_rlp);
        assert_eq!(raw.val_at::<u8>(0)?, 1);
        assert!(raw.val_at::<u64>(1)? > 0);
    }
    Ok(evidence)
}

fn period_evidence(application: &ProductionApplication, period: u64) -> Result<PeriodEvidence> {
    let query = application.query_client();
    let block = query.final_chain_block_by_number(period)?;
    let pbft = query.pbft_block_hash_by_period(period)?;
    assert!(block.found && pbft.found);
    Ok(PeriodEvidence {
        pbft_hash: pbft.hash,
        final_chain_hash: block.hash,
        header: block.header_rlp,
        receipts: query.transaction_receipts_by_block_number(period)?,
    })
}

fn check_inner_rollback() -> Result<Vec<PeriodEvidence>> {
    let root = tempfile::tempdir()?;
    let (selected, vrf) = fixture(root.path(), true)?;
    let selected = Arc::new(selected);
    let application = open(&selected, &vrf)?;
    let child = contract_address(0)?;
    let parent = contract_address(1)?;
    // Write slot zero, emit a log, then revert with the value 99.
    let child_runtime = [
        0x60, 99, 0x60, 0, 0x55, 0x60, 0, 0x60, 0, 0xa0, 0x60, 99, 0x60, 0, 0x52, 0x60, 32, 0x60,
        0, 0xfd,
    ];
    // Write slot zero before the call. Store the failure flag and revert data after it.
    let mut parent_runtime = vec![0x60, 7, 0x60, 0, 0x55];
    parent_runtime.extend_from_slice(&[0x60, 32, 0x60, 0, 0x60, 0, 0x60, 0, 0x60, 0, 0x73]);
    parent_runtime.extend_from_slice(&child);
    parent_runtime.extend_from_slice(&[
        0x5a, 0xf1, 0x15, 0x60, 2, 0x55, 0x60, 0, 0x51, 0x60, 3, 0x55, 0x60, 42, 0x60, 1, 0x55,
        0x60, 0, 0x60, 0, 0xa0, 0x00,
    ]);
    let first = publish(
        &application,
        &selected,
        vrf,
        vec![
            sign(&selected, 0, None, constructor(&child_runtime))?,
            sign(&selected, 1, None, constructor(&parent_runtime))?,
        ],
        1,
        0,
    )?;
    let second = publish(
        &application,
        &selected,
        vrf,
        vec![sign(&selected, 2, Some(parent), Vec::new())?],
        2,
        0,
    )?;
    assert!(rlp::Rlp::new(&second.receipts[0].receipt_rlp).val_at::<u64>(1)? > 40_000);
    let receipt = rlp::Rlp::new(&second.receipts[0].receipt_rlp);
    let logs = receipt.at(3)?;
    assert_eq!(logs.item_count()?, 1);
    assert_eq!(logs.at(0)?.val_at::<H160>(0)?.0, parent);

    drop(application);
    let application = open(&selected, &vrf)?;
    let query = application.query_client();
    assert_eq!(query.finalized_code(Some(2), child)?, child_runtime);
    assert_eq!(query.finalized_code(Some(2), parent)?, parent_runtime);
    assert_eq!(query.finalized_storage(Some(2), child, word(0))?, word(0));
    assert_eq!(query.finalized_storage(Some(2), parent, word(0))?, word(7));
    assert_eq!(query.finalized_storage(Some(2), parent, word(1))?, word(42));
    assert_eq!(query.finalized_storage(Some(2), parent, word(2))?, word(1));
    assert_eq!(query.finalized_storage(Some(2), parent, word(3))?, word(99));
    assert_eq!(period_evidence(&application, 2)?, second);
    Ok(vec![first, second])
}

fn check_destruction_and_recreation() -> Result<Vec<PeriodEvidence>> {
    let root = tempfile::tempdir()?;
    let (selected, vrf) = fixture(root.path(), true)?;
    let selected = Arc::new(selected);
    let application = open(&selected, &vrf)?;
    let factory = contract_address(0)?;
    // An empty call stores two words. A nonempty call destroys the child.
    let child_code = [
        0x36, 0x60, 0x0f, 0x57, 0x60, 7, 0x60, 0, 0x55, 0x60, 42, 0x60, 1, 0x55, 0, 0x5b, 0x33,
        0xff,
    ];
    let child_init = constructor(&child_code);
    let size = u8::try_from(child_init.len())?;
    // Use CREATE2 with a zero salt. Revert if creation returns the zero address.
    let mut factory_code = vec![
        0x60, size, 0x60, 0x19, 0x60, 0, 0x39, 0x60, 0, 0x60, size, 0x60, 0, 0x60, 0, 0xf5, 0x60,
        0x18, 0x57, 0x60, 0, 0x60, 0, 0xfd, 0x5b,
    ];
    factory_code.push(0x00);
    factory_code[3] = u8::try_from(factory_code.len())?;
    factory_code[17] = factory_code[3] - 2;
    factory_code.extend_from_slice(&child_init);
    let mut address_input = vec![0xff];
    address_input.extend_from_slice(&factory);
    address_input.extend_from_slice(&[0; 32]);
    address_input.extend_from_slice(rustaxa_types::keccak256(&child_init).as_bytes());
    let child: [u8; 20] = rustaxa_types::keccak256(&address_input).0[12..].try_into()?;

    let first = publish(
        &application,
        &selected,
        vrf,
        vec![
            sign(&selected, 0, None, constructor(&factory_code))?,
            sign(&selected, 1, Some(factory), Vec::new())?,
            sign(&selected, 2, Some(child), Vec::new())?,
        ],
        1,
        0,
    )?;
    let query = application.query_client();
    assert_eq!(query.finalized_code(Some(1), child)?, child_code);
    assert_eq!(query.finalized_storage(Some(1), child, word(0))?, word(7));
    assert_eq!(query.finalized_storage(Some(1), child, word(1))?, word(42));
    drop(query);

    let second = publish(
        &application,
        &selected,
        vrf,
        vec![sign(&selected, 3, Some(child), vec![1])?],
        2,
        0,
    )?;
    let query = application.query_client();
    assert!(query.finalized_account(Some(2), child)?.is_none());
    assert_eq!(query.finalized_storage(Some(2), child, word(0))?, word(0));
    drop(query);
    drop(application);

    let application = open(&selected, &vrf)?;
    let third = publish(
        &application,
        &selected,
        vrf,
        vec![
            sign(&selected, 4, Some(factory), Vec::new())?,
            sign(&selected, 5, Some(child), Vec::new())?,
            sign(&selected, 6, Some(child), vec![1])?,
            sign(&selected, 7, Some(factory), Vec::new())?,
        ],
        3,
        0,
    )?;
    drop(application);
    let application = open(&selected, &vrf)?;
    let query = application.query_client();
    assert!(query.finalized_account(Some(2), child)?.is_none());
    assert_eq!(query.finalized_code(Some(3), child)?, child_code);
    assert_eq!(query.finalized_storage(Some(3), child, word(0))?, word(0));
    assert_eq!(query.finalized_storage(Some(3), child, word(1))?, word(0));
    assert_eq!(query.finalized_storage(Some(1), child, word(1))?, word(42));
    assert_eq!(period_evidence(&application, 3)?, third);
    Ok(vec![first, second, third])
}

fn check_system_transaction() -> Result<Vec<PeriodEvidence>> {
    let root = tempfile::tempdir()?;
    let bridge: [u8; 20] = hex::decode("caf2b453fe8382a4b8110356df0508f6d71f22bf")?
        .try_into()
        .map_err(|_| anyhow::anyhow!("fixture bridge address must be 20 bytes"))?;
    let (selected, vrf) = select_fixture(root.path(), true, |genesis| {
        genesis["chain_id"] = 7777.into();
        genesis["initial_balances"][format!("0x{}", hex::encode(bridge))] = "0x1".into();
    })?;
    let bootstrap = selected.bootstrap();
    assert_eq!(bootstrap.pbft_config.ficus_activation_period, 20);
    assert_eq!(bootstrap.pbft_config.pillar_blocks_interval, 10);
    assert_eq!(
        bootstrap.final_chain_genesis_dpos_config.delegation_delay,
        1
    );
    assert_eq!(bootstrap.final_chain_bridge_contract_address, bridge);
    const SYSTEM_PERIOD: u64 = 19;

    // Answer shouldFinalizeEpoch() with true. Other calls write slot zero.
    let bridge_runtime = [
        0x60, 0, 0x35, 0x60, 0xe0, 0x1c, 0x63, 0x56, 0x70, 0x41, 0xcd, 0x14, 0x60, 0x15, 0x57,
        0x60, 1, 0x60, 0, 0x55, 0x00, 0x5b, 0x60, 1, 0x60, 0, 0x52, 0x60, 32, 0x60, 0, 0xf3,
    ];
    rustaxa_consensus::production_bootstrap::prepare_disposable_bridge_fixture(
        &selected,
        bridge_runtime.to_vec(),
    )?;
    let selected = Arc::new(selected);
    let application = open(&selected, &vrf)?;
    assert_eq!(
        application.query_client().finalized_code(Some(0), bridge)?,
        bridge_runtime
    );
    let evidence = (1..=SYSTEM_PERIOD)
        .map(|period| {
            publish(
                &application,
                &selected,
                vrf,
                vec![sign(&selected, period - 1, Some([0x79; 20]), Vec::new())?],
                period,
                usize::from(period == SYSTEM_PERIOD),
            )
        })
        .collect::<Result<Vec<_>>>()?;
    let query = application.query_client();
    assert_eq!(
        query.finalized_storage(Some(SYSTEM_PERIOD - 1), bridge, word(0))?,
        word(0)
    );
    assert_eq!(
        query.finalized_storage(Some(SYSTEM_PERIOD), bridge, word(0))?,
        word(1)
    );
    let last = evidence
        .last()
        .context("missing system transaction period")?;
    let system_transaction = rlp::Rlp::new(&last.receipts[1].transaction_rlp);
    assert_eq!(system_transaction.val_at::<H160>(3)?.0, bridge);
    assert_eq!(
        system_transaction.val_at::<Vec<u8>>(5)?,
        &rustaxa_types::keccak256(b"finalizeEpoch()").0[..4]
    );
    drop(query);
    drop(application);

    let application = open(&selected, &vrf)?;
    assert_eq!(
        application
            .query_client()
            .finalized_storage(Some(SYSTEM_PERIOD), bridge, word(0))?,
        word(1)
    );
    assert_eq!(&period_evidence(&application, SYSTEM_PERIOD)?, last);
    Ok(evidence)
}
