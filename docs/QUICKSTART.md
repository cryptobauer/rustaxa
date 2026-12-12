# Rustaxa quickstart

## Configure a local devnet node

Use an isolated node to check startup, RPC and restart. It can stay at
genesis without peers. To test finalization with several validators, use
the [Compose integration network](../simulations/README.md#integrate-with-another-test).

The example binds P2P to port 10002 and RPC to HTTP port 7777 and WebSocket
port 8777 on loopback. It has an empty boot-node list for local inspection.
For a networked devnet configuration, generate the devnet profile with its
boot peers. [Example node TOML](example_config.toml)

Install the [build prerequisites](BUILDING.md), then start in the repository
root. Use a new `operator/` directory to avoid overwriting an existing
configuration. The last command runs from that directory.

```sh
cargo build --locked --release
export PATH="$PWD/target/release:$PATH"
mkdir operator &&
  cp docs/example_config.toml operator/config.toml &&
  cd operator &&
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

Wait for `validator_ready` and check the bound addresses. The example writes
only to stderr. For file output, see [logging settings](logging.md).

## Check the running node

From another terminal, read the finalized height as a hexadecimal quantity.

```sh
curl -sS http://127.0.0.1:7777 -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"eth_blockNumber","params":[]}'
```

A fresh node can return `{"id":1,"jsonrpc":"2.0","result":"0x0"}`.
The value `0x0` means the finalized height is zero.

## Open the local dashboard

Stop the validator with Ctrl+C. Add this section to `operator/config.toml`
and restart. Choose an unused port. If the dashboard cannot bind its port,
startup fails.

```toml
[network.dashboard]
enabled = true
port = 18080
```

Open `http://127.0.0.1:18080/` from the validator host.

## Restart

After shutdown, run the same startup command from `operator/`. Repeat the
RPC check and confirm that the restored height matches the isolated node's
last finalized height.
The daemon checks the store identity against genesis. Keep the matching
wallet, genesis and both databases together.

The validator can communicate with remote lite nodes. Local Light mode is
unsupported. Qualify previously pruned stores before switching.
See [private chain replay](RELEASE_QUALIFICATION.md#replay-an-older-private-chain)
and [staged upgrades](RELEASE_QUALIFICATION.md#upgrade-peers-in-stages).
