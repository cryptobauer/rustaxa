use ethereum_types::{H160, H256, U256};
use rlp::RlpStream;
use rustaxa_consensus::{
    TransactionReceiptView, TransactionView, STORED_TRANSACTION_SOURCE_FINALIZED_SYSTEM,
    STORED_TRANSACTION_SOURCE_PENDING,
};
use rustaxa_types::keccak256;
use rustaxa_types::transaction::{
    encode_legacy_system_transaction, LegacySystemTransactionInput, TARAXA_SYSTEM_ACCOUNT,
};
use serde_json::{json, Value};

use super::{format_receipt, format_receipt_with_transaction, format_transaction, hex_data, Error};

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
