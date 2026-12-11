use super::{Cluster, HTTP, Run, quantity, text};
use crate::support::rpc;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{env, fs};

pub fn publication(current: &Run) -> Result<()> {
    let daemon = env::var_os("RUSTAXAD_OLD").context("set RUSTAXAD_OLD to the previous release")?;
    let previous = Run {
        daemon: fs::canonicalize(daemon)?,
        work: current.work.clone(),
    };
    ensure!(
        fs::read(&previous.daemon)? != fs::read(&current.daemon)?,
        "mixed release test requires distinct binaries"
    );
    let mut cluster =
        Cluster::start_with_releases(current, [&previous, &previous, current, current, current])?;
    let recipient = cluster.nodes[4].address.clone();
    let sender = cluster.nodes[2].address.clone();
    let mut authors = [false; 2];
    let mut history = Vec::new();
    for _ in 0..24 {
        let hash = cluster.send(2, Some(&recipient), 1, &[], Some(21_000), None)?;
        let receipt = cluster.receipts(std::slice::from_ref(&hash))?.remove(0);
        let (block, schedule) = finalized_block(&cluster, &hash, &receipt)?;
        let miner = text(&block["miner"])?;
        let index = cluster
            .nodes
            .iter()
            .position(|node| node.address.eq_ignore_ascii_case(miner))
            .context("block author is absent from the validator set")?;
        authors[usize::from(index >= 2)] = true;
        history.push((hash, receipt, (block, schedule)));
        if authors == [true, true] {
            break;
        }
    }
    ensure!(
        authors == [true, true],
        "expected a transaction block from each release"
    );
    let nonce = rpc(
        HTTP[2],
        "eth_getTransactionCount",
        json!([sender, "latest"]),
    )?;
    cluster.releases[2] = &previous;
    cluster.restart(2, true)?;
    for (hash, receipt, publication) in &history {
        ensure!(
            finalized_block(&cluster, hash, receipt)? == *publication,
            "block changed after downgrade"
        );
    }
    ensure!(
        rpc(
            HTTP[2],
            "eth_getTransactionCount",
            json!([sender, "latest"])
        )? == nonce
    );
    let head = rpc(HTTP[2], "eth_blockNumber", json!([]))?;
    let hash = cluster.send(2, Some(&recipient), 19, &[], Some(21_000), None)?;
    let receipt = cluster.receipts(std::slice::from_ref(&hash))?.remove(0);
    finalized_block(&cluster, &hash, &receipt)?;
    ensure!(quantity(text(&receipt["blockNumber"])?)? > quantity(text(&head)?)?);
    let tx = rpc(HTTP[2], "eth_getTransactionByHash", json!([hash]))?;
    ensure!(
        tx["nonce"] == nonce,
        "successor did not use the recovered nonce"
    );
    Ok(())
}

fn finalized_block(cluster: &Cluster<'_>, hash: &str, receipt: &Value) -> Result<(Value, Value)> {
    let height = &receipt["blockNumber"];
    cluster.agreed(height)?;
    let block = rpc(HTTP[0], "eth_getBlockByNumber", json!([height, false]))?;
    ensure!(block["hash"] == receipt["blockHash"] && receipt["transactionHash"] == hash);
    ensure!(
        block["transactions"]
            .as_array()
            .context("missing transaction list")?
            .contains(&json!(hash))
    );
    let schedule = rpc(HTTP[0], "taraxa_getScheduleBlockByPeriod", json!([height]))?;
    let digest = hex::decode(text(&schedule["block_hash"])?.trim_start_matches("0x"))?;
    ensure!(digest.len() == 32);
    ensure!(
        !text(&schedule["signature"])?
            .trim_start_matches("0x")
            .is_empty()
    );
    ensure!(
        text(&schedule["beneficiary"])?
            .trim_start_matches("0x")
            .eq_ignore_ascii_case(text(&block["miner"])?.trim_start_matches("0x"))
    );
    for port in HTTP {
        ensure!(rpc(port, "eth_getTransactionReceipt", json!([hash]))? == *receipt);
        ensure!(rpc(port, "taraxa_getScheduleBlockByPeriod", json!([height]))? == schedule);
        let pbft = rpc(port, "taraxa_pbftBlockHashByPeriod", json!([height]))?;
        ensure!(hex::decode(text(&pbft)?.trim_start_matches("0x"))? == digest);
    }
    Ok((block, schedule))
}
