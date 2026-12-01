# Python integration tests

Build the release validator first. From the repository root, run the suite with Python 3.11. [Build instructions](../../doc/building.md)

```sh
tests/py/run.sh --node_executable_path="$PWD/rust/target/release/rustaxad"
```

Set `PYTHON_BIN` to select a Python 3.11 executable. The runner reuses the virtual environment when the interpreter and requirements match. Use `tests/py/run.sh --setup-only` to install the Python dependencies.

The Solidity JSON-RPC case downloads a checksum-verified compiler on Linux x86-64. Set `SOLCX_BINARY_PATH` to select its cache directory. The recovery case uses checked-in bytecode and can run independently.

```sh
tests/py/run.sh --collect-only tests/test_concrete_root_recovery.py --node_executable_path="$PWD/rust/target/release/rustaxad"
```

The managed and remote fixtures use five TOML node profiles and JSON wallets and genesis files. The managed fixture builds a new five-validator genesis. A restart requires a
qualified store with the matching genesis.

To validate the managed profiles and the operator example with a release
daemon, run this command from the repository root.

```sh
python3 tests/py/node_configuration_examples.py --daemon rust/target/release/rustaxad
```

On Linux, use the Python 3.11 environment from `tests/py/run.sh --setup-only` and
add `--seed /path/to/native-publication-9` to check the documented commands and
the managed Python launcher. The driver copies the height-four integration
seed and checks finalized RPC results after start and restart in a private
network namespace. The managed launcher uses `clean_data=False` to resume
the supplied wallet, genesis and stores.
