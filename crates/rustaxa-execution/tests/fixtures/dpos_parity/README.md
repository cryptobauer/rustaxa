# Taraxa DPoS state-root reference

The Go test uses the state engine from taraxa-evm revision
`6c7e5338b22d5e596cc2365a88d1f94840e1ee1b`, pinned by the Taraxa node.
It executes one transaction per period, saves its signed bytes, and retains
the complete state history. The Rust test starts each period from the upstream parent root and
compares the execution error, gas, return data, logs and post-EndBlock root.
The current-fork fixture also deploys forwarding contracts and exercises
DPoS calls through CALL, CALLCODE and DELEGATECALL.

From the Rustaxa checkout, set `TARAXA_EVM` to a checkout of this revision
with its Go and RocksDB build dependencies available. Use a new output
directory for each run.

```sh
export RUSTAXA_DPOS_ORACLE="$(mktemp -d)"
cp crates/rustaxa-execution/tests/fixtures/dpos_parity/reference_test.go \
    "$TARAXA_EVM/taraxa/state/contracts/tests/dpos/rustaxa_oracle_test.go"
(cd "$TARAXA_EVM" && ORACLE_OUTPUT="$RUSTAXA_DPOS_ORACLE" \
    go test -count=1 ./taraxa/state/contracts/tests/dpos -run '^TestRustaxaReference$')
cargo test --locked -p rustaxa-execution --features production_integration_test \
    --lib imported_dpos_transactions_match_go_oracle -- --ignored --nocapture
```

The historical fixture crosses the Magnolia, Aspen, Ficus, Phalaenopsis,
Cornus and Cacti fork heights. It checks both claim-all selectors before
and after the selector change, including ABI failures and escrow transfers.
Use the same Go test file and an empty output directory.

```sh
export RUSTAXA_DPOS_ORACLE="$(mktemp -d)"
(cd "$TARAXA_EVM" && RUSTAXA_HISTORICAL_ORACLE_OUTPUT="$RUSTAXA_DPOS_ORACLE" \
    go test -count=1 ./taraxa/state/contracts/tests/dpos -run '^TestRustaxaHistorical$')
cargo test --locked -p rustaxa-execution --features production_integration_test \
    --lib imported_dpos_transactions_match_go_oracle -- --ignored --nocapture
```
