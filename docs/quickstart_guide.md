# Rustaxa quickstart

## Configure a local devnet node

The example binds P2P to port 10002 and RPC to HTTP port 7777 and WebSocket
port 8777 on loopback. It has an empty boot-node list for local inspection.
For a networked devnet configuration, generate the devnet profile with its
boot peers. [Example node TOML](example_config.toml)

Build the release validator, then run these commands from the repository root. [Build instructions](building.md)

```sh
export PATH="$PWD/target/release:$PATH"
mkdir -p operator
cp docs/example_config.toml operator/config.toml
cd operator
rustaxad --command config --chain devnet \
  --config config.toml --wallet wallet.json --genesis genesis.json
```

The config command validates the TOML and creates missing wallet and genesis
inputs. Git ignores the local `operator/` directory. The example expects
the primary database at `data/db/db` and the concrete state at
`data/db/state_db`, relative to the working directory.

```sh
rustaxad --config config.toml --wallet wallet.json --genesis genesis.json
```

The validator sends console logs to stderr. Generated configurations also write
rotating log files under the data directory. [Logging settings](logging.md)

## Check the running node

From another terminal, read the finalized height as a hexadecimal quantity.

```sh
curl -sS http://127.0.0.1:7777 -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"eth_blockNumber","params":[]}'
```

A fresh isolated node can return `0x0`. To run several peers on one machine, use the [Compose integration network](../simulations/README.md#integrate-with-another-test).

## Open the local dashboard

To enable the built-in dashboard, add this section to `config.toml` and
restart the validator.

```toml
[network.dashboard]
enabled = true
port = 8080
```

Open `http://127.0.0.1:8080/` from the validator host.

## Restart

Stop the validator and run the same startup command from the same directory. The daemon checks the store identity against genesis. Keep the matching wallet, genesis, and both databases together. Local Light mode is unsupported. Qualify previously pruned stores before switching. The validator can communicate with remote Light peers. [Release qualification](evm_cutover_validation.md)

## Replay an older private chain

Use the original genesis to replay an older private chain. During sync, the
validator checks the first delayed pre-Cornus commitment against local
execution and verifies the block's certificate. Later blocks use the rule
recorded in finalized local history. Fresh chains use the state-root rule
when proposing blocks.

To resume a pre-Cornus replay, a pruned database must retain the first
delayed commitment or enough records to verify its latest finalized
commitment. If both proofs are missing, restore a backup or sync a fresh
database.

## Upgrade peers in stages

During a rolling upgrade, the validator uses the older DAG repair interval
for peers that do not advertise period-based repair. A busy chain can take
longer to finalize transfers until the active validators finish the upgrade.
Check usable peers and finalized height during the rollout.
