use super::cluster::{quantity, text};
use super::support::rpc;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};

const IDENTITY_FIELDS: [&str; 5] = [
    "hash",
    "parentHash",
    "stateRoot",
    "transactionsRoot",
    "receiptsRoot",
];

pub(super) type BlockIdentity = [[u8; 32]; IDENTITY_FIELDS.len()];

pub(super) fn block_identity(block: &Value) -> Result<BlockIdentity> {
    let mut identity = BlockIdentity::default();
    for (field, bytes) in IDENTITY_FIELDS.into_iter().zip(&mut identity) {
        let encoded = block[field]
            .as_str()
            .and_then(|value| value.strip_prefix("0x"))
            .with_context(|| format!("expected 0x-prefixed hex string for {field}"))?;
        hex::decode_to_slice(encoded, bytes)
            .with_context(|| format!("expected 32 bytes of hex for {field}"))?;
    }
    Ok(identity)
}

#[test]
fn block_identity_accepts_five_distinct_hashes() {
    let block = identity_fixture();
    assert_eq!(
        block_identity(&block).unwrap(),
        [[1; 32], [2; 32], [3; 32], [4; 32], [5; 32]]
    );
}

#[test]
fn block_identity_rejects_malformed_fields() {
    let cases = [
        None,
        Some(Value::Null),
        Some(json!("0x01")),
        Some(json!(format!("0x{}", "zz".repeat(32)))),
        Some(json!("01".repeat(32))),
    ];
    for field in IDENTITY_FIELDS {
        for invalid in &cases {
            let mut block = identity_fixture();
            let fields = block.as_object_mut().unwrap();
            if let Some(value) = invalid {
                fields.insert(field.into(), value.clone());
            } else {
                fields.remove(field);
            }
            let error = block_identity(&block).unwrap_err();
            assert!(error.to_string().contains(field), "{field}: {error:#}");
        }
    }
}

#[cfg(test)]
fn identity_fixture() -> Value {
    Value::Object(
        IDENTITY_FIELDS
            .into_iter()
            .zip(1u8..)
            .map(|(field, byte)| {
                (
                    field.to_owned(),
                    json!(format!("0x{}", hex::encode([byte; 32]))),
                )
            })
            .collect(),
    )
}

pub fn check_blocks(
    ports: &[u16],
    accounts: &[&str],
    receipts: &[Value],
) -> Result<BTreeSet<String>> {
    let first = ports[0];
    let mut expected = HashMap::new();
    let mut last = 0;
    for receipt in receipts {
        expected.insert(text(&receipt["transactionHash"])?, receipt);
        last = last.max(quantity(text(&receipt["blockNumber"])?)?);
    }
    let zero = rpc(first, "eth_getBlockByNumber", json!(["0x0", false]))?;
    block_identity(&zero).context("invalid genesis block identity")?;
    let mut parent = text(&zero["hash"])?.to_owned();
    let mut blocks = BTreeSet::new();
    for number in 1..=last {
        let height = format!("0x{number:x}");
        let block = rpc(first, "eth_getBlockByNumber", json!([height, true]))?;
        block_identity(&block).with_context(|| format!("invalid block identity at {height}"))?;
        let hash = text(&block["hash"])?;
        ensure!(block["number"] == height && block["parentHash"] == parent);
        ensure!(accounts.iter().any(|address| {
            block["miner"]
                .as_str()
                .is_some_and(|miner| miner.eq_ignore_ascii_case(address))
        }));
        ensure!(text(&block["miner"])?.eq_ignore_ascii_case(text(&block["author"])?));
        ensure!(quantity(text(&block["gasLimit"])?)? == 315_000_000);
        let extra = text(&block["extraData"])?;
        // The cluster genesis activates Ficus at period 20.
        if number < 20 {
            ensure!(extra == "0x", "unexpected extra data on period {number}");
        } else {
            let bytes = hex::decode(extra.strip_prefix("0x").context("missing hex prefix")?)?;
            let fields = rlp::Rlp::new(&bytes);
            ensure!(
                fields.item_count()? == 6,
                "invalid Ficus extra data on period {number}"
            );
            ensure!(
                matches!(fields.at(5)?.data()?.len(), 0 | 32),
                "invalid Ficus pillar hash"
            );
        }
        ensure!(
            block["mixHash"] == format!("0x{}", "00".repeat(32))
                && block["nonce"] == "0x0000000000000000"
                && block["sha3Uncles"]
                    == "0x1dcc4de8dec75d7aab85b567b6ccd41ad312451b948a7413f0a142fd40d49347"
                && block["uncles"] == json!([])
                && block["difficulty"] == "0x0"
                && block["totalDifficulty"] == "0x0"
        );

        let transactions = block["transactions"]
            .as_array()
            .context("missing expanded transactions")?;
        let mut compact = block.clone();
        compact["transactions"] =
            Value::Array(transactions.iter().map(|tx| tx["hash"].clone()).collect());
        for &port in ports {
            ensure!(rpc(port, "eth_getBlockByNumber", json!([height, true]))? == block);
            ensure!(rpc(port, "eth_getBlockByNumber", json!([height, false]))? == compact);
            ensure!(rpc(port, "eth_getBlockByHash", json!([hash, true]))? == block);
            ensure!(rpc(port, "eth_getBlockByHash", json!([hash, false]))? == compact);
            let count = rpc(
                port,
                "eth_getBlockTransactionCountByNumber",
                json!([height]),
            )?;
            ensure!(quantity(text(&count)?)? == transactions.len() as u64);
        }
        let mut cumulative = 0;
        for (index, tx) in transactions.iter().enumerate() {
            let tx_hash = text(&tx["hash"])?;
            let receipt = expected
                .remove(tx_hash)
                .with_context(|| format!("unexpected transaction {tx_hash}"))?;
            for &port in ports {
                ensure!(&rpc(port, "eth_getTransactionByHash", json!([tx_hash]))? == tx);
                ensure!(
                    &rpc(
                        port,
                        "eth_getTransactionByBlockNumberAndIndex",
                        json!([height, format!("0x{index:x}")])
                    )? == tx
                );
            }
            let used = quantity(text(&receipt["gasUsed"])?)?;
            cumulative += used;
            ensure!(
                used <= quantity(text(&tx["gas"])?)?
                    && quantity(text(&receipt["cumulativeGasUsed"])?)? == cumulative
            );
            ensure!(
                receipt.get("root").is_none()
                    && receipt["from"] == tx["from"]
                    && receipt["to"] == tx["to"]
            );
            ensure!(receipt["blockNumber"] == height && receipt["blockHash"] == hash);
            ensure!(quantity(text(&receipt["transactionIndex"])?)? == index as u64);
            let logs = receipt["logs"].as_array().context("missing receipt logs")?;
            for log in logs {
                ensure!(log["blockNumber"] == height && log["blockHash"] == hash);
                ensure!(
                    log["transactionHash"] == tx_hash
                        && log["transactionIndex"] == receipt["transactionIndex"]
                        && log["removed"] == false
                );
            }
        }
        parent = hash.to_owned();
        blocks.insert(parent.clone());
    }
    ensure!(
        expected.is_empty(),
        "finalized blocks omitted expected transactions"
    );
    Ok(blocks)
}
