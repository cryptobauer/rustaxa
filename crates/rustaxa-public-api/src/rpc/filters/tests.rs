use ethereum_types::{Bloom, BloomInput, H160, H256};
use rlp::RlpStream;
use rustaxa_consensus::TransactionReceiptView;
use serde_json::json;

use super::logs::matching_blocks;
use super::*;

#[test]
fn filter_ids_and_pending_updates_follow_the_legacy_contract() {
    let filters = FilterState::default();
    assert_eq!(filters.install(Filter::Blocks(Vec::new())), "0x4");
    assert_eq!(filters.install(Filter::Pending(Vec::new())), "0x5");
    assert_eq!(
        filters.install(Filter::Logs {
            criteria: Arc::new(LogFilter::subscription(&Value::Null).unwrap()),
            updates: Vec::new(),
        }),
        "0x6"
    );
    assert_eq!(filters.install(Filter::Pending(Vec::new())), "0x9");
    let hash = [0x45; 32];
    filters.observe_pending_transaction(hash);
    assert_eq!(filters.poll(4), json!([]));
    assert_eq!(
        filters.poll(filter_id(&json!("5")).unwrap()),
        json!([hash_json(&hash)])
    );
    assert_eq!(filters.poll(5), json!([]));
    assert_eq!(filters.poll(9), json!([hash_json(&hash)]));
    assert_eq!(filters.uninstall(5), true);
    assert_eq!(filters.uninstall(5), false);
    assert_eq!(filters.poll(5), json!([]));
    assert!(filters.log_filter(4).is_none());
    assert!(
        matches!(filter_id(&json!("invalid")), Err(Error::Internal(message)) if message == "stoull")
    );
}

#[test]
fn history_reads_leave_the_idle_deadline_unchanged() {
    let filters = FilterState::default();
    filters.install(Filter::Logs {
        criteria: Arc::new(LogFilter::subscription(&json!({})).unwrap()),
        updates: Vec::new(),
    });
    let before = filters.state.lock().unwrap().watches[&6].last_poll;
    assert!(filters.log_filter(6).is_some());
    assert_eq!(filters.state.lock().unwrap().watches[&6].last_poll, before);
    {
        let mut state = filters.state.lock().unwrap();
        state.last_sweep -= IDLE_TIMEOUT * 2;
        state.watches.get_mut(&6).unwrap().last_poll -= IDLE_TIMEOUT * 2;
    }
    assert!(filters.log_filter(6).is_none());
    assert_eq!(filters.poll(6), json!([]));
}

#[test]
fn native_receipt_logs_keep_transaction_and_receipt_indices() {
    let address = [0x12; 20];
    let topic = [0x34; 32];
    let unrelated = [0x55; 32];
    let hash = [0x56; 32];
    let tx_hash = [0x78; 32];
    let rows = [2, 4].map(|transaction_index| TransactionReceiptView {
        found: true,
        transaction_hash: tx_hash,
        block_number: 3,
        transaction_index,
        block_hash_found: true,
        block_hash: hash,
        receipt_rlp: receipt(address, [unrelated, topic]),
        ..Default::default()
    });
    let logs = FinalizedLogs::decode(rows.to_vec(), 3, Some(hash)).unwrap();
    let filter = LogFilter::polling(
        &json!({
            "fromBlock": "0x3",
            "toBlock": "0x3",
            "address": [format!("0x{}", hex::encode(address)), "0x9999999999999999999999999999999999999999"],
            "topics": [[Value::Null, hash_json(&topic)], Value::Null],
        }),
        || panic!("an explicit start block must skip the head lookup"),
    ).unwrap();
    let expected = |transaction_index| {
        json!({
            "address": format!("0x{}", hex::encode(address)),
            "topics": [hash_json(&topic), hash_json(&unrelated)],
            "data": "0x0102",
            "blockNumber": "0x3",
            "blockHash": hash_json(&hash),
            "transactionHash": hash_json(&tx_hash),
            "transactionIndex": transaction_index,
            "logIndex": "0x1",
            "removed": false,
        })
    };
    assert_eq!(logs.matching(&filter), [expected("0x2"), expected("0x4")]);
    let out_of_range = LogFilter::polling(&json!({}), || Ok(4)).unwrap();
    assert!(logs.matching(&out_of_range).is_empty());
    assert!(FinalizedLogs::decode(rows.to_vec(), 3, Some([0x99; 32])).is_err());
    let mut corrupt = rows;
    corrupt[0].receipt_rlp.clear();
    assert!(FinalizedLogs::decode(corrupt.to_vec(), 3, Some(hash)).is_err());
}

#[test]
fn block_updates_and_matching_logs_are_delivered_once() {
    let filters = FilterState::default();
    let hash = [0x45; 32];
    assert_eq!(filters.install(Filter::Blocks(Vec::new())), "0x4");
    filters
        .observe_finalized(2, hash, || panic!("no log filter is installed"))
        .unwrap();
    assert_eq!(filters.poll(4), json!([hash_json(&hash)]));

    let criteria = LogFilter::polling(&json!({"fromBlock": "0x3"}), || unreachable!()).unwrap();
    filters.install(Filter::Logs {
        criteria: Arc::new(criteria),
        updates: Vec::new(),
    });
    let view = TransactionReceiptView {
        found: true,
        transaction_hash: [0x67; 32],
        block_number: 3,
        transaction_index: 0,
        block_hash_found: true,
        block_hash: hash,
        receipt_rlp: receipt([0x12; 20], [[0x34; 32], [0x56; 32]]),
        ..Default::default()
    };
    filters
        .observe_finalized(3, hash, || FinalizedLogs::decode(vec![view], 3, Some(hash)))
        .unwrap();
    assert_eq!(filters.poll(4), json!([hash_json(&hash)]));
    assert_eq!(filters.poll(4), json!([]));
    let logs = filters.poll(6);
    assert_eq!(logs.as_array().unwrap().len(), 2);
    assert_eq!(logs[0]["blockHash"], hash_json(&hash));
    assert_eq!(logs[1]["logIndex"], "0x1");
    assert_eq!(filters.poll(6), json!([]));
}

#[test]
fn bloom_replay_intersects_clauses_and_unions_alternatives() {
    let address = [0x24; 20];
    let first_topic = [0x34; 32];
    let second_topic = [0x45; 32];
    let criteria = json!({
        "address": format!("0x{}", hex::encode(address)),
        "topics": [[hash_json(&first_topic), hash_json(&second_topic)]],
    });
    let filter = LogFilter::subscription(&criteria).unwrap();
    let with_address = Bloom::from(BloomInput::Raw(&address));
    let with_first = Bloom::from(BloomInput::Raw(&first_topic));
    let blocks = matching_blocks(&filter, |bloom| {
        Ok(if bloom == with_address.0 {
            vec![1, 3, 4]
        } else if bloom == with_first.0 {
            vec![4, 2]
        } else {
            assert_eq!(bloom, Bloom::from(BloomInput::Raw(&second_topic)).0);
            vec![5, 3, 4]
        })
    })
    .unwrap()
    .unwrap();
    assert_eq!(blocks.into_iter().collect::<Vec<_>>(), [3, 4]);
}

fn receipt(address: [u8; 20], topics: [[u8; 32]; 2]) -> Vec<u8> {
    let mut raw = RlpStream::new_list(5);
    raw.append(&1u8);
    raw.append(&21000u64);
    raw.append(&42000u64);
    raw.begin_list(2);
    for topics in [topics, [topics[1], topics[0]]] {
        raw.begin_list(3);
        raw.append(&H160(address));
        raw.begin_list(2);
        for topic in topics {
            raw.append(&H256(topic));
        }
        raw.append(&[1u8, 2].as_slice());
    }
    raw.append_empty_data();
    raw.out().to_vec()
}
