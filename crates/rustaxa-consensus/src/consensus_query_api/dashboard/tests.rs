use super::*;
use ethereum_types::U256;
use k256::ecdsa::SigningKey;
use k256::ecdsa::signature::hazmat::PrehashSigner;
use rustaxa_storage::Config;
use rustaxa_types::codec::rlp::dag::encode_signed_dag_block;
use rustaxa_types::codec::rlp::final_chain::{
    LegacyBlockHeaderRlp, LegacyBlockHeaderRlpInput, StoredBlockHeaderRlpOwned,
};
use rustaxa_types::transaction::{
    LegacySystemTransactionInput, LegacyTransactionInput, LegacyTransactionSigner,
    encode_legacy_system_transaction,
};

const PERIOD: u64 = 7;
const FIRST_PAGE: Page = Page {
    offset: 0,
    limit: 2,
};

fn query() -> (tempfile::TempDir, ConsensusQueryApi) {
    let directory = tempfile::tempdir().unwrap();
    let storage = Arc::new(Storage::new(Config::new(directory.path().to_owned())).unwrap());
    (directory, ConsensusQueryApi::new(storage))
}

fn signed_pbft(period: u64, timestamp: u64) -> Vec<u8> {
    let mut unsigned = RlpStream::new_list(7);
    unsigned.append(&H256::from_low_u64_be(1));
    unsigned.append(&H256::from_low_u64_be(2));
    unsigned.append(&H256::from_low_u64_be(3));
    unsigned.append(&H256::from_low_u64_be(4));
    unsigned.append(&period);
    unsigned.append(&timestamp);
    unsigned.begin_list(0);
    let unsigned = unsigned.out();
    let signing_key = SigningKey::from_slice(&[9; 32]).unwrap();
    let (signature, recovery) = signing_key
        .sign_prehash(keccak256(&unsigned).as_bytes())
        .unwrap();
    let mut signature = signature.to_bytes().to_vec();
    signature.push(recovery.to_byte());
    let mut block = RlpStream::new_list(8);
    for field in Rlp::new(&unsigned).iter() {
        block.append_raw(field.as_raw(), 1);
    }
    block.append(&signature);
    block.out().to_vec()
}

fn period_data(block: &[u8], votes: &[u8], dag: &[u8], transactions: &[Vec<u8>]) -> Vec<u8> {
    let mut data = RlpStream::new_list(4);
    data.append_raw(block, 1);
    data.append_raw(votes, 1);
    data.append_raw(dag, 1);
    data.begin_list(transactions.len());
    for tx in transactions {
        data.append_raw(tx, 1);
    }
    data.out().to_vec()
}

#[test]
fn dashboard_matches_the_observed_target_and_certificate_identity() -> Result<()> {
    let (_directory, api) = query();
    let pbft = signed_pbft(PERIOD, 100);
    let canonical = keccak256(&pbft);
    let losing = H256::repeat_byte(22);
    api.storage
        .period()
        .write(PERIOD, &period_data(&pbft, &[0xc0], &[0xc0], &[]))?;
    let period = |target| DetailRequest::Period {
        period: PERIOD,
        target,
    };
    assert_eq!(
        api.dashboard_detail(period(Some(canonical.0)), PERIOD - 1)?
            .0,
        DetailStatus::Pending
    );
    assert_eq!(
        api.dashboard_detail(period(Some(losing.0)), PERIOD)?,
        (
            DetailStatus::Mismatch,
            json!({
                "period": "7",
                "canonical_hash": hex_data(canonical.as_bytes()),
                "observed_hash": hex_data(losing.as_bytes()),
            })
        ),
    );
    let (status, data) = api.dashboard_detail(period(Some(canonical.0)), PERIOD)?;
    assert_eq!(status, DetailStatus::Available);
    assert_eq!(data["timestamp"], "100");
    let empty_schedule = DetailRequest::PeriodDag {
        period: PERIOD,
        page: FIRST_PAGE,
    };
    assert_eq!(
        api.dashboard_detail(empty_schedule, PERIOD)?.1["items"],
        json!([])
    );

    let certificate = DetailRequest::Certificate {
        period: PERIOD,
        page: Page {
            offset: 50,
            limit: 1,
        },
    };
    let certified_pbft = signed_pbft(PERIOD + 1, 110);
    for (hash, period, step) in [
        (losing, PERIOD, 3),
        (canonical, PERIOD - 1, 3),
        (canonical, PERIOD, 2),
    ] {
        let bundle = vote_bundle(hash, period, step);
        api.storage.period().write(
            PERIOD + 1,
            &period_data(&certified_pbft, &bundle, &[0xc0], &[]),
        )?;
        assert_eq!(
            api.dashboard_detail(certificate, PERIOD + 1)?,
            empty(DetailStatus::Unavailable)
        );
    }
    let bundle = vote_bundle(canonical, PERIOD, 3);
    api.storage.period().write(
        PERIOD + 1,
        &period_data(&certified_pbft, &bundle, &[0xc0], &[]),
    )?;
    assert_eq!(
        api.dashboard_detail(certificate, PERIOD)?.0,
        DetailStatus::Unavailable
    );
    let (status, detail) = api.dashboard_detail(certificate, PERIOD + 1)?;
    assert_eq!(status, DetailStatus::Available);
    assert_eq!(detail["vote_count"], "52");
    assert_eq!(detail["next_offset"], 51);
    let signer = LegacyTransactionSigner::new(&[4; 32])?;
    assert_eq!(
        detail["items"],
        json!([{"index": "50", "voter": hex_data(signer.address().as_bytes())}])
    );
    let (_, detail) = api.dashboard_detail(
        DetailRequest::Certificate {
            period: PERIOD,
            page: Page {
                offset: 51,
                limit: 1,
            },
        },
        PERIOD + 1,
    )?;
    assert_eq!(detail["items"], json!([{"index": "51", "voter": null}]));
    Ok(())
}

fn vote_bundle(hash: H256, period: u64, step: u64) -> Vec<u8> {
    let mut votes = RlpStream::new_list(5);
    votes
        .append(&hash)
        .append(&period)
        .append(&2_u64)
        .append(&step);
    let proof = [7_u8; 80];
    let mut sortition = RlpStream::new_list(4);
    sortition
        .append(&period)
        .append(&2_u64)
        .append(&step)
        .append(&proof.as_slice());
    let digest = crate::pbft_vote_validation::legacy_pbft_vote_signing_hash(hash, &sortition.out());
    let (signature, recovery) = SigningKey::from_slice(&[4; 32])
        .unwrap()
        .sign_prehash(digest.as_bytes())
        .unwrap();
    let mut valid = [0; 65];
    valid[..64].copy_from_slice(&signature.to_bytes());
    valid[64] = recovery.to_byte();

    votes.begin_list(52);
    for index in 0..52 {
        let signature = if index == 50 { valid } else { [0; 65] };
        votes
            .begin_list(2)
            .append(&proof.as_slice())
            .append(&signature.as_slice());
    }
    votes.out().to_vec()
}

fn dag_block(timestamp: u64, transactions: Vec<H256>) -> DagBlock {
    DagBlock {
        pivot: H256::repeat_byte(6),
        level: 1,
        timestamp,
        vdf: vec![3; 128],
        tips: vec![H256::repeat_byte(8); 40],
        transactions,
        signature: [0; 65],
        gas_estimation: 0,
    }
}

fn compact_dag_block(block: &DagBlock) -> Vec<u8> {
    let full = encode_signed_dag_block(block);
    let mut compact = RlpStream::new_list(7);
    for (index, field) in Rlp::new(&full).iter().enumerate() {
        if index != 5 {
            compact.append_raw(field.as_raw(), 1);
        }
    }
    compact.out().to_vec()
}

#[test]
fn dashboard_pages_a_dense_dag_schedule_and_preserves_duplicate_inclusion() -> Result<()> {
    const DAG_BLOCKS: usize = 8192;
    const INCLUDED_HASHES: usize = 128;
    let (_directory, api) = query();
    let transactions: Vec<_> = (0..INCLUDED_HASHES)
        .map(|index| H256::from_low_u64_be(index as u64))
        .collect();
    let mut bundle = RlpStream::new_list(3);
    bundle.append_list(&transactions);
    bundle.begin_list(DAG_BLOCKS);
    for _ in 0..DAG_BLOCKS {
        bundle.begin_list(INCLUDED_HASHES);
        for index in 0..INCLUDED_HASHES {
            bundle.append(&index);
        }
    }
    bundle.begin_list(DAG_BLOCKS);
    for index in 0..DAG_BLOCKS {
        bundle.append_raw(&compact_dag_block(&dag_block(index as u64, Vec::new())), 1);
    }
    let row = period_data(&signed_pbft(PERIOD, 100), &[0xc0], &bundle.out(), &[]);
    api.storage.period().write(PERIOD, &row)?;

    let page = Page {
        offset: DAG_BLOCKS - 2,
        limit: 1,
    };
    let (status, detail) = api.dashboard_detail(
        DetailRequest::PeriodDag {
            period: PERIOD,
            page,
        },
        PERIOD,
    )?;
    assert_eq!(status, DetailStatus::Available);
    assert_eq!(detail["next_offset"], DAG_BLOCKS - 1);
    let first_block = dag_block((DAG_BLOCKS - 2) as u64, transactions.clone());
    let first_hash = keccak256(&encode_signed_dag_block(&first_block));
    assert_eq!(
        detail["items"],
        json!([{
            "hash": hex_data(first_hash.as_bytes()),
            "index": (DAG_BLOCKS - 2).to_string(),
        }])
    );

    for position in [DAG_BLOCKS - 2, DAG_BLOCKS - 1] {
        let bytes = encode_signed_dag_block(&dag_block(position as u64, transactions.clone()));
        let hash = keccak256(&bytes);
        let mut location = RlpStream::new_list(2);
        location.append(&PERIOD).append(&position);
        let mut batch = api.storage.create_write_batch();
        api.storage.batch_put_raw(
            &mut batch,
            rustaxa_storage::Column::DagBlockPeriod,
            hash.as_bytes(),
            &location.out(),
        )?;
        api.storage.commit_write_batch_with_sync(batch, false)?;
        let request = DetailRequest::Dag {
            hash: hash.0,
            page: Page {
                offset: 127,
                limit: 50,
            },
        };
        assert_eq!(
            api.dashboard_detail(request, PERIOD - 1)?.0,
            DetailStatus::Pending
        );
        let (status, detail) = api.dashboard_detail(request, PERIOD)?;
        assert_eq!(status, DetailStatus::Available);
        assert_eq!(detail["position"], position.to_string());
        assert_eq!(
            detail["items"],
            json!([{"hash": hex_data(transactions[127].as_bytes()), "index": "127"}])
        );
        assert_eq!(detail["omitted_tips"], 8);
        assert!(detail["next_offset"].is_null());
    }
    Ok(())
}

#[test]
fn dashboard_checks_execution_order_and_bounds_raw_receipt_logs() -> Result<()> {
    let (_directory, mut api) = query();
    let final_chain = FinalChain::new(
        api.storage.clone(),
        10_000_000_u64.into(),
        11,
        Vec::new(),
        Vec::new(),
        rustaxa_types::GenesisDposConfig::default(),
    )?;
    let pbft = signed_pbft(PERIOD, 100);
    let raw = api.storage.final_chain().block_header_raw(0)?.unwrap();
    let mut stored = StoredFinalChainBlockHeader::try_from(StoredBlockHeaderRlp::new(&raw))?;
    stored.gas_used = 44_u64.into();
    let stored = StoredBlockHeaderRlpOwned::from(&stored);
    let header = LegacyBlockHeaderRlp::try_from(
        LegacyBlockHeaderRlpInput::new(
            StoredBlockHeaderRlp::new(stored.as_bytes()),
            final_chain.block_gas_limit().as_u64(),
            final_chain.genesis_timestamp(),
        )
        .block_number(PERIOD.into())
        .signed_pbft_block(SignedPbftBlockRlp::new(&pbft)),
    )?;
    let execution_hash = header.hash()?;
    api.live_final_chain = Some(Arc::new(final_chain));

    let input = LegacyTransactionInput {
        nonce: U256::zero(),
        value: U256::from(77),
        gas_price: U256::one(),
        gas: 70_000,
        data: vec![0x12, 0x34, 0x56, 0x78, 0x99],
        receiver: Some(H160::repeat_byte(9)),
        chain_id: 0,
    };
    let first = LegacyTransactionSigner::new(&[1; 32])?.sign(&input)?;
    let second = LegacyTransactionSigner::new(&[2; 32])?.sign(&input)?;
    let system = encode_legacy_system_transaction(&LegacySystemTransactionInput {
        data: Vec::new(),
        receiver: None,
        ..input
    });
    let hashes = [keccak256(&first), keccak256(&second), keccak256(&system)];
    let mut systems = RlpStream::new_list(1);
    systems.append(&hashes[2]);
    api.storage
        .transaction()
        .write_period_system_hashes(PERIOD, &systems.out())?;
    api.storage.transaction().write_system(hashes[2], &system)?;
    for (index, hash) in hashes.into_iter().enumerate() {
        api.storage
            .transaction()
            .write_location(hash, PERIOD, index as u32, index == 2)?;
    }
    api.storage.period().write(
        PERIOD,
        &period_data(&pbft, &[0xc0], &[0xc0], &[first.clone(), second.clone()]),
    )?;
    let receipt = receipt(53, 8192);
    let mut receipts = RlpStream::new_list(3);
    for _ in 0..3 {
        receipts.append_raw(&receipt, 1);
    }
    api.storage.final_chain().write_block_header(
        PERIOD,
        execution_hash,
        stored.as_bytes(),
        &receipts.out(),
    )?;

    let mut batch = api.storage.create_write_batch();
    let competing_receipt = [0xc5, 0x01, 0x63, 0x63, 0xc0, 0x80];
    api.storage.batch_put_raw(
        &mut batch,
        rustaxa_storage::Column::FinalChainReceiptByTrxHash,
        hashes[0].as_bytes(),
        &competing_receipt,
    )?;
    api.storage.commit_write_batch_with_sync(batch, false)?;

    let page = Page {
        offset: 1,
        limit: 50,
    };
    let execution = DetailRequest::Execution {
        period: PERIOD,
        page,
    };
    let (status, detail) = api.dashboard_detail(execution, PERIOD)?;
    assert_eq!(status, DetailStatus::Available);
    assert_eq!(detail["hash"], hex_data(execution_hash.as_bytes()));
    assert_eq!(
        detail["items"],
        json!([
            {"hash": hex_data(hashes[1].as_bytes()), "index": "1", "system": false},
            {"hash": hex_data(hashes[2].as_bytes()), "index": "2", "system": true}
        ])
    );
    let request = DetailRequest::Transaction {
        hash: hashes[0].0,
        page,
    };
    let (status, detail) = api.dashboard_detail(request, PERIOD)?;
    assert_eq!(status, DetailStatus::Available);
    assert_eq!(detail["selector"], "0x12345678");
    assert_eq!(detail["value_wei"], "77");
    assert_eq!(detail["gas_used"], "44");
    assert_eq!(detail["success"], false);
    assert_eq!(detail["next_offset"], 51);
    let items = detail["items"].as_array().unwrap();
    assert_eq!(items.len(), 50);
    assert_eq!(items[49]["index"], "50");
    assert_eq!(items[49]["data"].as_str().unwrap().len(), 2 + 1024 * 2);
    assert_eq!(items[49]["omitted_data_bytes"], 8192 - 1024);
    let system_detail = api
        .dashboard_detail(
            DetailRequest::Transaction {
                hash: hashes[2].0,
                page,
            },
            PERIOD,
        )?
        .1;
    assert_eq!(system_detail["system"], true);
    assert!(system_detail["to"].is_null());
    assert_eq!(
        system_detail["from"],
        hex_data(&rustaxa_types::transaction::SYSTEM_ACCOUNT)
    );

    let mut batch = api.storage.create_write_batch();
    api.storage.batch_delete_raw(
        &mut batch,
        rustaxa_storage::Column::FinalChainReceiptByPeriod,
        &PERIOD.to_le_bytes(),
    )?;
    api.storage.batch_delete_raw(
        &mut batch,
        rustaxa_storage::Column::TrxPeriod,
        hashes[1].as_bytes(),
    )?;
    api.storage.commit_write_batch_with_sync(batch, false)?;
    let (_, fallback) = api.dashboard_detail(request, PERIOD)?;
    assert_eq!(fallback["success"], true);
    assert_eq!(fallback["gas_used"], "99");
    assert_eq!(
        api.dashboard_detail(execution, PERIOD)?,
        empty(DetailStatus::Unavailable)
    );

    let other_pbft = signed_pbft(PERIOD, 101);
    api.storage.period().write(
        PERIOD,
        &period_data(&other_pbft, &[0xc0], &[0xc0], &[first, second]),
    )?;
    assert_eq!(
        api.dashboard_detail(execution, PERIOD)
            .unwrap_err()
            .to_string(),
        "DASHBOARD_EXECUTION_HEADER_HASH_MISMATCH"
    );
    Ok(())
}

fn receipt(count: usize, bytes_per_log: usize) -> Vec<u8> {
    let mut receipt = RlpStream::new_list(5);
    receipt.append(&0_u8).append(&44_u64).append(&100_u64);
    receipt.begin_list(count);
    let data = vec![42_u8; bytes_per_log];
    for _ in 0..count {
        receipt.begin_list(3).append(&H160::repeat_byte(7));
        receipt.append_list(&[H256::repeat_byte(6)]);
        receipt.append(&data);
    }
    receipt.append_empty_data();
    receipt.out().to_vec()
}

#[test]
fn dashboard_keeps_balance_absence_and_missing_state_distinct() {
    let huge = BigUint::from(1_u8) << 256_usize;
    let (_, detail) = balance_details(
        PERIOD,
        [0; 20],
        BalanceSide::Present(huge.clone()),
        BalanceSide::Absent,
    );
    assert_eq!(
        detail["after"],
        json!({"status": "absent", "balance_wei": "0"})
    );
    assert_eq!(detail["net_change_wei"], format!("-{huge}"));
    let (status, detail) = balance_details(
        0,
        [0; 20],
        BalanceSide::Unavailable,
        BalanceSide::Present(huge),
    );
    assert_eq!(status, DetailStatus::Available);
    assert!(detail["previous_period"].is_null());
    assert_eq!(detail["before"], json!({"status": "unavailable"}));
    assert!(detail["net_change_wei"].is_null());
}

#[test]
fn dashboard_rejects_large_periods_and_checks_dag_expansion_before_reconstruction() -> Result<()> {
    let (_directory, api) = query();
    let period = DetailRequest::Period {
        period: PERIOD,
        target: None,
    };
    api.storage
        .period()
        .write(PERIOD, &vec![0; MAX_PERIOD_BYTES + 1])?;
    assert_eq!(
        api.dashboard_detail(period, PERIOD)?,
        empty(DetailStatus::TooLarge)
    );

    let index_count = MAX_DAG_PAGE_BYTES / 33 + 1;
    let mut bundle = RlpStream::new_list(3);
    bundle.begin_list(1).append(&H256::zero());
    bundle.begin_list(1).begin_list(index_count);
    for _ in 0..index_count {
        bundle.append(&0_u32);
    }
    bundle.begin_list(1).begin_list(0);
    let pbft = signed_pbft(PERIOD, 100);
    api.storage
        .period()
        .write(PERIOD, &period_data(&pbft, &[0xc0], &bundle.out(), &[]))?;
    let dag_page = DetailRequest::PeriodDag {
        period: PERIOD,
        page: FIRST_PAGE,
    };
    assert_eq!(
        api.dashboard_detail(dag_page, PERIOD)?,
        empty(DetailStatus::TooLarge)
    );
    Ok(())
}

#[test]
fn dashboard_shortens_the_dag_page_and_gives_the_next_absolute_offset() -> Result<()> {
    let (_directory, api) = query();
    let count = MAX_DAG_PAGE_BYTES / 60;
    let packed_block = compact_dag_block(&dag_block(1, Vec::new()));
    let mut bundle = RlpStream::new_list(3);
    bundle.begin_list(1).append(&H256::zero());
    bundle.begin_list(2);
    for _ in 0..2 {
        bundle.begin_list(count);
        for _ in 0..count {
            bundle.append(&0_u32);
        }
    }
    bundle
        .begin_list(2)
        .append_raw(&packed_block, 1)
        .append_raw(&packed_block, 1);
    let pbft = signed_pbft(PERIOD, 100);
    api.storage
        .period()
        .write(PERIOD, &period_data(&pbft, &[0xc0], &bundle.out(), &[]))?;
    let (status, first) = api.dashboard_detail(
        DetailRequest::PeriodDag {
            period: PERIOD,
            page: FIRST_PAGE,
        },
        PERIOD,
    )?;
    assert_eq!(status, DetailStatus::Available);
    assert_eq!(first["items"].as_array().unwrap().len(), 1);
    assert_eq!(first["next_offset"], 1);
    let page = Page {
        offset: 1,
        limit: 2,
    };
    let (status, second) = api.dashboard_detail(
        DetailRequest::PeriodDag {
            period: PERIOD,
            page,
        },
        PERIOD,
    )?;
    assert_eq!(status, DetailStatus::Available);
    assert_eq!(second["items"][0]["index"], "1");
    assert_eq!(second["items"][0]["hash"], first["items"][0]["hash"]);
    assert!(second["next_offset"].is_null());
    Ok(())
}
