# Validator black-box tests

These tests start the release validator as a child process. The test crate has no dependencies on validator crates. It checks operator files and process output, then makes HTTP and WebSocket requests to the running nodes.

## Run the tests

Run from the repository root on Linux with user, mount and network namespaces
available. Use a private artifact directory. The five cases below can run
without an existing chain. For release acceptance criteria, see
[release qualification](../../docs/RELEASE_QUALIFICATION.md#release-qualification).

```sh
just build
export RUSTAXAD="$PWD/target/release/rustaxad"
export RUSTAXA_BLACKBOX_ARTIFACTS=/path/to/private/artifacts
mkdir -p "$RUSTAXA_BLACKBOX_ARTIFACTS"

cargo test --locked -p rustaxa-blackbox -- --ignored finalized_roots_survive_restart
cargo test --locked -p rustaxa-blackbox -- --ignored ethereum_contract_calls_and_filters
cargo test --locked -p rustaxa-blackbox -- --ignored operator_examples
cargo test --locked -p rustaxa-blackbox -- --ignored operator_logging
cargo test --locked -p rustaxa-blackbox -- --ignored operator_wallets
```

### Tests with a seed

To run all nine cases, set `RUSTAXA_BLACKBOX_SEED` to a qualified Devnet
height-four seed with its original `genesis.json`, `wallet.json` and
`data/db` directory. Replace the path below with your seed directory.

```sh
export RUSTAXA_BLACKBOX_SEED=/path/to/qualified-seed
cargo test --locked -p rustaxa-blackbox -- --ignored
```

Each case uses a private network, home and working directory. Cases that
need the seed work on a copy. On failure, inspect the reported directory
for logs and test stores. The regular `just check` compiles these tests
and skips their execution.

## Case coverage

| Case | Coverage |
| --- | --- |
| `finalized_roots_survive_restart` | Five validators agree on roots and receipts across graceful shutdown and SIGKILL. They finalize another transaction after recovery. |
| `ethereum_contract_calls_and_filters` | Five validators exercise signed transactions, Solidity deployment, calls, gas estimates, storage, receipts, and filters over HTTP and WebSocket. The fixture includes its Solidity source. |
| `operator_examples` | The documented profile and the five cluster profiles generate the correct operator files. With a seed, the example starts and restarts with the documented arguments. |
| `operator_cli` | Command dispatch, release version, key derivation, secret-safe diagnostics, and the scope of destructive maintenance flags. |
| `operator_files` | Generation, permissions, explicit updates, preservation on failure, and restart with the updated inputs. |
| `operator_restart` | Fresh and existing-store startup, finalized RPC results, listener ports, and refusal of invalid store pairs and genesis inputs. |
| `operator_services` | Optional listeners, RPC modules, network overrides, and rejection of unsupported Light mode. |
| `operator_logging` | Structured readiness and HTTP logs, live reload, failed reload, and restart. |
| `operator_wallets` | Wallet ordering, overrides, secret removal from process arguments, and refusal of invalid or duplicate identities. |

## Mixed-release test

For a release pair that supports reopening completed stores in either direction,
run the mixed-release test separately. Set `RUSTAXAD` to the candidate and
`RUSTAXAD_OLD` to the previous stock executable.

```sh
RUSTAXAD_OLD=/path/to/previous/rustaxad cargo test --locked -p rustaxa-blackbox \
  --features mixed-release --test validator -- mixed_release_publication --exact --ignored
```

Two previous-release and three candidate validators must agree on finalized
payments authored by both releases. A candidate node then reopens its completed
store with the previous binary, reads the same history, and participates in
finalizing another payment with the recovered account nonce.
