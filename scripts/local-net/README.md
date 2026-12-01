# Run a local validator network

The launcher generates a private chain, starts validators and RPC nodes, and can send test transactions from a funded faucet. Use a development machine. Generated profiles listen on all interfaces by default.

From the repository root, build the validator and install the launcher dependencies in a virtual environment.

```sh
make build
python3 -m venv ~/.venvs/rustaxa-local-net
~/.venvs/rustaxa-local-net/bin/pip install -r scripts/local-net/requirements.txt
~/.venvs/rustaxa-local-net/bin/python scripts/local-net/local-net start \
  --consensus-nodes 1 --rpc-nodes 1 rust/target/release/rustaxad
```

The first consensus node serves HTTP RPC on port 7017. The first RPC node uses port 7117. From another terminal, query either node.

```sh
curl -sS http://127.0.0.1:7117 -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"eth_chainId","params":[]}'
```

Press Ctrl-C in the launcher terminal to stop the network. Run the same command from the same directory to reuse its wallets, genesis, settings, and databases under `local-net-data/`. You can add RPC nodes on restart. To create a different validator set, start in a fresh directory and use absolute paths for the launcher and validator.

Use `--tps 1` to send one faucet transfer per second, or `--enable-test-rpc` to enable the test methods. Both options are off by default.
