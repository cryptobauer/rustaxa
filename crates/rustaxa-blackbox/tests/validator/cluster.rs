use super::blocks::{BlockIdentity, block_identity};
use super::support::*;
use super::websocket::WebSocket;
use anyhow::{Context, Result, ensure};
use k256::ecdsa::SigningKey;
use k256::ecdsa::signature::hazmat::PrehashSigner;
use rlp::RlpStream;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tiny_keccak::{Hasher, Keccak};

#[cfg(feature = "mixed-release")]
#[path = "mixed_release.rs"]
pub mod mixed_release;

const HTTP: [u16; 5] = [7782, 7778, 7779, 7780, 7781];
const WS: [u16; 5] = [8777, 8778, 8779, 8780, 8781];

struct Node {
    dir: PathBuf,
    key: SigningKey,
    address: String,
    vrf: String,
    process: Option<Process>,
}

impl Node {
    fn start(&mut self, run: &Run, port: u16, label: &str) -> Result<()> {
        let mut process = Process::start(
            run.command(
                &self.dir,
                &[
                    "--config",
                    "config.toml",
                    "--wallet",
                    "wallet.json",
                    "--genesis",
                    "genesis.json",
                ],
            ),
            self.dir.join(format!("{label}.log")),
        )?;
        process.ready(port)?;
        self.process = Some(process);
        Ok(())
    }
}

struct Cluster<'a> {
    releases: [&'a Run; 5],
    nodes: Vec<Node>,
    nonces: HashMap<usize, u64>,
}

impl<'a> Cluster<'a> {
    fn start(run: &'a Run) -> Result<Self> {
        Self::start_with_releases(run, [run; 5])
    }

    fn start_with_releases(run: &Run, releases: [&'a Run; 5]) -> Result<Self> {
        let fixture = Path::new(FIXTURES).join("validator_cluster");
        let mut nodes = Vec::new();
        for i in 1..=5 {
            let dir = run.work.join(format!("node-{i}"));
            fs::create_dir(&dir)?;
            let config = fs::read_to_string(fixture.join(format!("config{i}.toml")))?;
            let mut config = config.parse::<toml_edit::DocumentMut>()?;
            config["data_path"] = toml_edit::value("data");
            fs::write(dir.join("config.toml"), config.to_string())?;
            fs::copy(
                fixture.join(format!("wallet{i}.json")),
                dir.join("wallet.json"),
            )?;
            let wallet = read_json(&dir.join("wallet.json"))?;
            let key = SigningKey::from_slice(&decode(text(&wallet["node_secret"])?)?)?;
            let public = key.verifying_key().to_sec1_point(false);
            let address = hex_data(&hash(&public.as_bytes()[1..])[12..]);
            let secret = text(&wallet["vrf_secret"])?.trim_start_matches("0x");
            let vrf = format!("0x{}", &secret[64..]);
            nodes.push(Node {
                dir,
                key,
                address,
                vrf,
                process: None,
            });
        }
        let first = &nodes[0].dir;
        run.invoke(
            first,
            "generate",
            &[
                "--command",
                "config",
                "--config",
                "config.toml",
                "--wallet",
                "wallet.json",
                "--genesis",
                "genesis.json",
                "--chain-id",
                "0",
            ],
            None,
        )?;
        let mut genesis = read_json(&first.join("genesis.json"))?;
        let stake = quantity128(text(&genesis["dpos"]["validator_maximum_stake"])?)?;
        let mut balances = serde_json::Map::new();
        let mut validators = Vec::new();
        for (i, node) in nodes.iter().enumerate() {
            let address = node.address.trim_start_matches("0x");
            let stake_hex = format!("0x{stake:x}");
            balances.insert(
                address.into(),
                json!(format!("0x{:x}", stake + 0x1ff_ffff_ffff_ffff)),
            );
            validators.push(json!({"address":address,"commission":"0x0","delegations":{address:stake_hex},
                "description":format!("Rustaxa integration validator {}", i + 1),"endpoint":"","owner":address,"vrf_key":node.vrf}));
        }
        genesis["initial_balances"] = balances.into();
        genesis["dpos"]["initial_validators"] = validators.into();
        for (i, node) in nodes.iter_mut().enumerate() {
            write_json(&node.dir.join("genesis.json"), &genesis)?;
            node.start(releases[i], HTTP[i], "start")?;
        }
        let result = Self {
            releases,
            nodes,
            nonces: HashMap::new(),
        };
        result.connected()?;
        Ok(result)
    }

    fn connected(&self) -> Result<()> {
        poll(Duration::from_secs(60), || {
            for port in HTTP {
                let peers = rpc(port, "net_peerCount", json!([]))?;
                if quantity(text(&peers)?)? < 2 {
                    return Ok(None);
                }
            }
            Ok(Some(()))
        })
    }

    fn restart(&mut self, index: usize, graceful: bool) -> Result<()> {
        let node = &mut self.nodes[index];
        node.process
            .take()
            .context("missing validator process")?
            .stop(graceful)?;
        node.start(self.releases[index], HTTP[index], "restart")?;
        self.connected()
    }

    fn send(
        &mut self,
        signer: usize,
        to: Option<&str>,
        value: u64,
        data: &[u8],
        gas: Option<u64>,
        ws: Option<&mut WebSocket>,
    ) -> Result<String> {
        let node = &self.nodes[signer];
        let latest = rpc(
            HTTP[0],
            "eth_getTransactionCount",
            json!([node.address, "latest"]),
        )?;
        let nonce = self
            .nonces
            .get(&signer)
            .copied()
            .unwrap_or(1)
            .max(quantity(text(&latest)?)?);
        let gas_price = rpc(HTTP[0], "eth_gasPrice", json!([]))?;
        let price = quantity(text(&gas_price)?)?;
        let mut tx = json!({"from":node.address,"nonce":format!("0x{nonce:x}"),"gasPrice":gas_price,
            "value":format!("0x{value:x}"),"data":hex_data(data)});
        if let Some(to) = to {
            tx["to"] = json!(to);
        }
        let gas = match gas {
            Some(gas) => gas,
            None => quantity(text(&rpc(HTTP[0], "eth_estimateGas", json!([tx]))?)?)?,
        };
        let destination = to.map(decode).transpose()?.unwrap_or_default();
        let mut unsigned = RlpStream::new_list(6);
        unsigned
            .append(&nonce)
            .append(&price)
            .append(&gas)
            .append(&destination.as_slice())
            .append(&value)
            .append(&data);
        let (signature, recovery) = node.key.sign_prehash(&hash(&unsigned.out()))?;
        let mut signed = RlpStream::new_list(9);
        signed
            .append(&nonce)
            .append(&price)
            .append(&gas)
            .append(&destination.as_slice())
            .append(&value)
            .append(&data)
            .append(&(27 + recovery.to_byte()));
        for scalar in signature.to_bytes().as_chunks::<32>().0 {
            signed.append(
                &scalar
                    .iter()
                    .position(|byte| *byte != 0)
                    .map_or(&[][..], |index| &scalar[index..]),
            );
        }
        let params = json!([hex_data(&signed.out())]);
        let result = match ws {
            Some(ws) => ws.rpc("eth_sendRawTransaction", params)?,
            None => rpc(HTTP[0], "eth_sendRawTransaction", params)?,
        };
        self.nonces.insert(signer, nonce + 1);
        Ok(text(&result)?.to_owned())
    }

    fn receipts(&self, hashes: &[String]) -> Result<Vec<Value>> {
        hashes
            .iter()
            .map(|hash| {
                poll(Duration::from_secs(90), || {
                    let mut prior = None;
                    for port in HTTP {
                        let receipt = rpc(port, "eth_getTransactionReceipt", json!([hash]))?;
                        if receipt.is_null() {
                            return Ok(None);
                        }
                        ensure!(receipt["status"] == "0x1", "transaction failed: {receipt}");
                        if let Some(prior) = prior.as_ref() {
                            ensure!(
                                prior == &receipt,
                                "validators disagree on the receipt for {hash}"
                            );
                        }
                        prior = Some(receipt);
                    }
                    Ok(prior)
                })
                .with_context(|| format!("waiting for receipt {hash}"))
            })
            .collect()
    }

    fn agreed(&self, number: &Value) -> Result<BlockIdentity> {
        poll(Duration::from_secs(60), || {
            let mut reference = None;
            for port in HTTP {
                let block = rpc(port, "eth_getBlockByNumber", json!([number, false]))?;
                if block.is_null() {
                    return Ok(None);
                }
                let identity = block_identity(&block).with_context(|| {
                    format!("invalid block identity at {number} on port {port}")
                })?;
                if let Some(expected) = &reference {
                    if expected != &identity {
                        return Ok(None);
                    }
                } else {
                    reference = Some(identity);
                }
            }
            Ok(reference)
        })
    }
}

pub fn recovery(run: &Run) -> Result<()> {
    let mut cluster = Cluster::start(run)?;
    let probe =
        decode("601a600c600039601a6000f33660241460125760005460005260206000f35b60043560005500")?;
    let deployment = cluster.send(0, None, 0, &probe, None, None)?;
    let mut all_receipts = cluster.receipts(&[deployment])?;
    let address = text(&all_receipts[0]["contractAddress"])?.to_owned();
    let set = |n: u8| [&selector("set(uint256)")[..], &[0; 31], &[n]].concat();
    let first = cluster.send(0, Some(&address), 0, &set(7), None, None)?;
    all_receipts.extend(cluster.receipts(&[first])?);
    let call = cluster.send(0, Some(&address), 0, &set(11), None, None)?;
    let recipient = cluster.nodes[1].address.clone();
    let transfer = cluster.send(2, Some(&recipient), 101, &[], None, None)?;
    let submitted = [call, transfer];
    let before = cluster.receipts(&submitted)?;
    let height = before
        .iter()
        .map(|receipt| quantity(text(&receipt["blockNumber"])?))
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .max()
        .context("missing finalized height")?;
    let height = json!(format!("0x{height:x}"));
    let identity = cluster.agreed(&height)?;
    for (index, graceful) in [(0, true), (1, false)] {
        cluster.restart(index, graceful)?;
        ensure!(
            cluster.agreed(&height)? == identity,
            "finalized roots changed after restart"
        );
        ensure!(
            cluster.receipts(&submitted)? == before,
            "receipts changed after restart"
        );
        let value = rpc(
            HTTP[index],
            "eth_call",
            json!([{"to":address,"data":hex_data(&selector("value()"))},"latest"]),
        )?;
        ensure!(
            quantity(text(&value)?)? == 11,
            "contract storage changed after restart"
        );
    }
    let next = cluster.send(4, Some(&recipient), 151, &[], None, None)?;
    let receipts = cluster.receipts(&[next])?;
    cluster.agreed(&receipts[0]["blockNumber"])?;
    all_receipts.extend(before);
    all_receipts.extend(receipts);
    let accounts: Vec<_> = cluster
        .nodes
        .iter()
        .map(|node| node.address.as_str())
        .collect();
    super::blocks::check_blocks(&HTTP, &accounts, &all_receipts)?;
    Ok(())
}

pub fn ethereum(run: &Run) -> Result<()> {
    let mut cluster = Cluster::start(run)?;
    let mut block_filters = Vec::new();
    let mut pending_filters = Vec::new();
    for port in HTTP {
        block_filters.push(rpc(port, "eth_newBlockFilter", json!([]))?);
        pending_filters.push(rpc(port, "eth_newPendingTransactionFilter", json!([]))?);
    }
    let mut init = decode(include_str!("../fixtures/greeter.hex").trim())?;
    init.extend(string_argument("Hello"));
    let deploy = cluster.send(0, None, 0, &init, Some(2_000_000), None)?;
    let mut hashes = vec![deploy];
    let receipt = cluster.receipts(&hashes)?.remove(0);
    let address = text(&receipt["contractAddress"])?.to_owned();
    greeting(HTTP[0], &address, "Hello", None)?;
    for index in 0..7 {
        let target = cluster.nodes[index % 5].address.clone();
        let hash = cluster.send(0, Some(&target), 100, &[], None, None)?;
        cluster
            .receipts(std::slice::from_ref(&hash))
            .context("HTTP transfer")?;
        hashes.push(hash);
    }
    let update = [
        selector("setGreeting(string)").to_vec(),
        string_argument("foo"),
    ]
    .concat();
    let updated = cluster
        .send(0, Some(&address), 0, &update, None, None)
        .context("estimate and submit setGreeting")?;
    cluster
        .receipts(std::slice::from_ref(&updated))
        .context("finalize setGreeting")?;
    hashes.push(updated);
    let mut ws = WebSocket::open(WS[0])?;
    for round in [5, 2] {
        let mut batch = Vec::new();
        for signer in 0..round {
            let target = cluster.nodes[(signer + 1) % 5].address.clone();
            batch.push(cluster.send(signer, Some(&target), 100, &[], None, Some(&mut ws))?);
        }
        cluster
            .receipts(&batch)
            .context("WebSocket transfer batch")?;
        hashes.extend(batch);
    }
    greeting(HTTP[0], &address, "foo", Some(&mut ws))?;
    let topic = hex_data(&hash(b"MyEvent(uint256)"));
    let all = ws.rpc(
        "eth_newFilter",
        json!([{"address":address,"topics":[topic]}]),
    )?;
    let blocks = ws.rpc("eth_newBlockFilter", json!([]))?;
    let mut events = Vec::new();
    for number in 0..3 {
        let data = [selector("fireEvent(uint256)").to_vec(), word(number)].concat();
        let tx = cluster.send(0, Some(&address), 0, &data, None, Some(&mut ws))?;
        let receipt = cluster.receipts(std::slice::from_ref(&tx))?.remove(0);
        let logs = receipt["logs"].as_array().context("missing event logs")?;
        ensure!(
            logs.len() == 1
                && logs[0]["data"] == hex_data(&word(number))
                && logs[0]["topics"] == json!([topic]),
            "invalid Solidity event: {logs:?}"
        );
        events.push(logs[0].clone());
        hashes.push(tx);
    }
    // Receipt reads can precede delivery. Block and log filters receive
    // their updates under the same registry lock for each finalized block.
    let last = &events.last().context("missing events")?["blockHash"];
    poll(Duration::from_secs(5), || {
        let changes = ws.rpc("eth_getFilterChanges", json!([blocks]))?;
        let hashes = changes.as_array().context("expected block hashes")?;
        Ok(hashes.contains(last).then_some(()))
    })
    .with_context(|| format!("waiting for block filter delivery of {last}"))?;
    ensure!(ws.rpc("eth_uninstallFilter", json!([blocks]))? == true);
    let changes = ws.rpc("eth_getFilterChanges", json!([all]))?;
    ensure!(
        changes == json!(events),
        "event filter changes {changes} differ from receipts {events:?}"
    );
    ensure!(
        ws.rpc("eth_getFilterLogs", json!([all]))? == json!(events),
        "event filter logs differ from receipts"
    );
    let matching = ws.rpc(
        "eth_getLogs",
        json!([{"address":address,"topics":[topic],"fromBlock":"earliest"}]),
    )?;
    let selected: Vec<_> = matching
        .as_array()
        .context("missing event logs")?
        .iter()
        .filter(|log| log["data"] == hex_data(&word(1)))
        .cloned()
        .collect();
    ensure!(
        selected.as_slice() == &events[1..2],
        "event value filter disagrees with receipt"
    );
    ensure!(
        ws.rpc("eth_uninstallFilter", json!([all]))? == true,
        "event filter did not uninstall"
    );

    ensure!(
        ws.rpc("eth_getFilterLogs", json!([all]))? == json!([]),
        "uninstalled filter returned logs"
    );
    ensure!(
        ws.rpc("eth_getFilterChanges", json!([all]))? == json!([]),
        "uninstalled filter returned changes"
    );
    let accounts: Vec<_> = cluster
        .nodes
        .iter()
        .map(|node| node.address.as_str())
        .collect();
    let blocks = super::blocks::check_blocks(&HTTP, &accounts, &cluster.receipts(&hashes)?)?;
    let expected: BTreeSet<_> = hashes.into_iter().collect();
    for (i, port) in HTTP.into_iter().enumerate() {
        for (filter, expected) in [
            (&block_filters[i], &blocks),
            (&pending_filters[i], &expected),
        ] {
            let response = rpc(port, "eth_getFilterChanges", json!([filter]))?;
            let actual = response
                .as_array()
                .context("missing filter changes")?
                .iter()
                .map(|value| Ok(text(value)?.to_owned()))
                .collect::<Result<BTreeSet<_>>>()?;
            ensure!(
                &actual == expected,
                "filter {filter} on {port}: expected {expected:?}, got {actual:?}"
            );
        }
    }
    Ok(())
}

fn greeting(port: u16, address: &str, expected: &str, ws: Option<&mut WebSocket>) -> Result<()> {
    let params = json!([{"to":address,"data":hex_data(&selector("greet()"))},"latest"]);
    let actual = match ws {
        Some(ws) => ws.rpc("eth_call", params)?,
        None => rpc(port, "eth_call", params)?,
    };
    ensure!(
        actual == hex_data(&string_argument(expected)),
        "greeting call returned {actual}"
    );
    let storage = rpc(port, "eth_getStorageAt", json!([address, "0x0", "latest"]))?;
    ensure!(
        decode(text(&storage)?)?.starts_with(expected.as_bytes()),
        "storage does not contain the greeting"
    );
    Ok(())
}

pub fn text(value: &Value) -> Result<&str> {
    value
        .as_str()
        .with_context(|| format!("expected a string: {value}"))
}
pub fn quantity(value: &str) -> Result<u64> {
    Ok(u64::try_from(quantity128(value)?)?)
}
fn quantity128(value: &str) -> Result<u128> {
    let value = value.trim_start_matches("0x");
    let value = value.trim_start_matches('0');
    if value.is_empty() {
        return Ok(0);
    }
    Ok(u128::from_str_radix(value, 16)?)
}
fn decode(value: &str) -> Result<Vec<u8>> {
    Ok(hex::decode(value.trim_start_matches("0x"))?)
}
fn hex_data(bytes: &[u8]) -> String {
    format!("0x{}", hex::encode(bytes))
}
fn hash(bytes: &[u8]) -> [u8; 32] {
    let mut result = [0; 32];
    let mut hash = Keccak::v256();
    hash.update(bytes);
    hash.finalize(&mut result);
    result
}
fn selector(signature: &str) -> [u8; 4] {
    hash(signature.as_bytes())[..4].try_into().unwrap()
}
fn word(value: u64) -> Vec<u8> {
    let mut bytes = vec![0; 24];
    bytes.extend(value.to_be_bytes());
    bytes
}
fn string_argument(value: &str) -> Vec<u8> {
    let mut result = [
        word(32),
        word(value.len() as u64),
        value.as_bytes().to_vec(),
    ]
    .concat();
    result.resize(result.len().next_multiple_of(32), 0);
    result
}
