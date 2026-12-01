# Rustaxa quickstart

## Configure a local devnet node

The example binds P2P to port 10002 and RPC to HTTP port 7777 and WebSocket
port 8777 on loopback. It has an empty boot-node list for local inspection.
For a networked devnet configuration, generate the devnet profile with its
boot peers. [Example node TOML](example_config.toml)

With `rustaxad` installed on your PATH, run these commands from the repository root.

```sh
mkdir -p operator
cp doc/example_config.toml operator/config.toml
cd operator
rustaxad --command config --chain devnet \
  --config config.toml --wallet wallet.json --genesis genesis.json
```

The config command validates the TOML and creates missing wallet and genesis
inputs. For restart, use the wallet and genesis that belong to the qualified
store. The example expects the primary database at `data/db/db` and the
concrete state at `data/db/state_db`, relative to the working directory.

```sh
rustaxad --config config.toml --wallet wallet.json --genesis genesis.json
```

On startup, the daemon checks the store identity against genesis. Keep the two
stores and their finalized history together. [Release qualification](evm_cutover_validation.md)

## Container image

Build from the repository root and check the installed validator.

```sh
docker build -t rustaxa .
docker run --rm rustaxa rustaxad --version
```
