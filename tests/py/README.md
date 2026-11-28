# Python integration tests

Run the suite with Python 3.11 and a built node executable.

```sh
./run.sh --node_executable_path=/build/bin/taraxad
```

Set `PYTHON_BIN` to select a Python 3.11 executable. The runner reuses the virtual environment when the interpreter and requirements match. Use `./run.sh --setup-only` to install the Python dependencies.

The Solidity JSON-RPC case downloads a checksum-verified compiler on Linux x86-64. Set `SOLCX_BINARY_PATH` to select its cache directory. The recovery case uses checked-in bytecode and can run independently.

```sh
./run.sh --collect-only tests/test_concrete_root_recovery.py --node_executable_path=/build/bin/taraxad
```
