use ethereum_types::{H160, H256, U256};
use rlp::RlpStream;
use rustaxa_consensus::{
    STORED_TRANSACTION_SOURCE_FINALIZED_SYSTEM, STORED_TRANSACTION_SOURCE_PENDING,
    TransactionReceiptView, TransactionView,
};
use rustaxa_types::keccak256;
use rustaxa_types::transaction::{
    LegacySystemTransactionInput, TARAXA_SYSTEM_ACCOUNT, encode_legacy_system_transaction,
};
use serde_json::{Value, json};

use super::{Error, format_receipt, format_receipt_with_transaction, format_transaction, hex_data};

fn system_transaction() -> Vec<u8> {
    encode_legacy_system_transaction(&LegacySystemTransactionInput {
        nonce: U256::from(1),
        value: U256::zero(),
        gas_price: U256::zero(),
        gas: 21_000,
        data: vec![0, 0xfa],
        receiver: Some(H160::repeat_byte(0x11)),
        chain_id: 17,
    })
}

#[test]
fn pending_transaction_has_null_location_and_omits_receiver_for_creation() {
    let mut rlp = RlpStream::new_list(9);
    rlp.append(&2u64);
    rlp.append(&1u64);
    rlp.append(&53_000u64);
    rlp.append_empty_data();
    rlp.append(&0u64);
    rlp.append(&[0xaa, 0xbb].as_slice());
    rlp.append(&1u64);
    rlp.append_empty_data();
    rlp.append_empty_data();
    let bytes = rlp.out().to_vec();
    let transaction = format_transaction(&TransactionView {
        found: true,
        source: STORED_TRANSACTION_SOURCE_PENDING,
        hash: keccak256(&bytes).0,
        transaction_rlp: bytes,
        ..TransactionView::default()
    })
    .unwrap();
    assert_eq!(transaction["blockNumber"], Value::Null);
    assert_eq!(transaction["blockHash"], Value::Null);
    assert_eq!(transaction["transactionIndex"], Value::Null);
    assert_eq!(transaction["input"], "0xaabb");
    assert_eq!(transaction["chainId"], "0x1");
    assert!(transaction.get("to").is_none());
}

#[test]
fn system_receipt_preserves_per_receipt_log_indexes_and_wire_signature() {
    let transaction_rlp = system_transaction();
    let transaction_hash = keccak256(&transaction_rlp).0;
    let topic = H256::repeat_byte(0x34);
    let mut receipt = RlpStream::new_list(5);
    receipt.append(&1u8);
    receipt.append(&21_000u64);
    receipt.append(&42_000u64);
    receipt.begin_list(2);
    for address in [H160::repeat_byte(0x22), H160::repeat_byte(0x23)] {
        receipt.begin_list(3);
        receipt.append(&address);
        receipt.begin_list(1);
        receipt.append(&topic);
        receipt.append(&[0, 0x55].as_slice());
    }
    receipt.append_empty_data();
    let view = TransactionReceiptView {
        found: true,
        transaction_hash,
        transaction_source: STORED_TRANSACTION_SOURCE_FINALIZED_SYSTEM,
        transaction_rlp,
        receipt_rlp: receipt.out().to_vec(),
        block_number: 5,
        transaction_index: 2,
        is_system: true,
        block_hash_found: true,
        block_hash: [0x44; 32],
    };
    let (receipt, transaction) = format_receipt_with_transaction(&view).unwrap();
    assert_eq!(format_receipt(&view).unwrap(), receipt);
    assert_eq!(transaction["chainId"], "0x0");
    assert_eq!(transaction["v"], "0x17");
    assert_eq!(transaction["sig"], format!("0x{}11", "00".repeat(64)));
    assert_eq!(receipt["from"], hex_data(&TARAXA_SYSTEM_ACCOUNT));
    assert_eq!(receipt["contractAddress"], Value::Null);
    assert_eq!(receipt["cumulativeGasUsed"], "0xa410");
    assert_ne!(receipt["logsBloom"], format!("0x{}", "00".repeat(256)));
    let logs = receipt["logs"].as_array().unwrap();
    assert_eq!(logs.len(), 2);
    assert_eq!(logs[0]["logIndex"], "0x0");
    assert_eq!(
        logs[1],
        json!({
            "blockNumber": "0x5",
            "blockHash": hex_data(&view.block_hash),
            "transactionHash": hex_data(&transaction_hash),
            "transactionIndex": "0x2",
            "logIndex": "0x1",
            "address": hex_data(&[0x23; 20]),
            "data": "0x0055",
            "topics": [hex_data(topic.as_bytes())],
            "removed": false,
        })
    );
}

#[test]
fn hash_mismatch_is_an_owner_error() {
    let result = format_transaction(&TransactionView {
        found: true,
        source: STORED_TRANSACTION_SOURCE_FINALIZED_SYSTEM,
        transaction_rlp: system_transaction(),
        ..TransactionView::default()
    });
    assert!(
        matches!(result, Err(Error::Internal(error)) if error == "CONSENSUS_QUERY_ETH_TRANSACTION_HASH_MISMATCH")
    );
}

#[test]
fn finalized_receipt_rejects_incomplete_lists_and_accepts_legacy_empty_addresses() {
    let transaction_rlp = system_transaction();
    let mut view = TransactionReceiptView {
        found: true,
        transaction_source: STORED_TRANSACTION_SOURCE_FINALIZED_SYSTEM,
        transaction_hash: keccak256(&transaction_rlp).0,
        transaction_rlp,
        block_hash_found: true,
        ..Default::default()
    };
    // Status, gas used, cumulative gas used, logs, optional contract address.
    for address in [0x80, 0xc0] {
        view.receipt_rlp = vec![0xc5, 1, 1, 1, 0xc0, address];
        assert_eq!(
            format_receipt(&view).unwrap()["contractAddress"],
            Value::Null
        );
    }
    for receipt in [
        vec![0xc5, 1, 1, 1, 0x80, 0x80], // Data in place of the log list.
        vec![0xc6, 1, 1, 1, 0xc1, 0xb8, 0x80], // Incomplete item inside the log list.
        vec![0xc6, 1, 1, 1, 0xc0, 0x80, 0xb8], // Incomplete sixth field.
        vec![0xc5, 1, 1, 1, 0xc0, 0x80, 0xb8], // Bytes after the receipt.
    ] {
        view.receipt_rlp = receipt;
        assert!(matches!(format_receipt(&view), Err(Error::Internal(_))));
    }
    view.receipt_rlp = vec![0xd9, 1, 1, 1, 0xc0, 0x94];
    view.receipt_rlp.extend([1; 20]);
    assert_eq!(
        format_receipt(&view).unwrap()["contractAddress"],
        hex_data(&[1; 20])
    );
    // The same 20 bytes encoded as a list cannot name a contract.
    view.receipt_rlp[5] = 0xd4;
    assert!(matches!(format_receipt(&view), Err(Error::Internal(_))));

    for topics in [&[0x80][..], &[0xc1, 0xb8]] {
        let mut receipt = RlpStream::new_list(5);
        receipt.append(&1u8).append(&1u8).append(&1u8);
        receipt.begin_list(1).begin_list(3);
        receipt.append(&H160::zero());
        receipt.append_raw(topics, 1);
        receipt.append_empty_data().append_empty_data();
        view.receipt_rlp = receipt.out().to_vec();
        assert!(matches!(format_receipt(&view), Err(Error::Internal(_))));
    }
}
