# Taraxa DPoS state-root reference

The Go test uses the state engine from taraxa-evm revision
`6c7e5338b22d5e596cc2365a88d1f94840e1ee1b`, pinned by the Taraxa node.
It executes one transaction per period, saves its signed bytes, and retains
the complete state history. The Rust test starts each period from the upstream parent root and
compares the execution error, gas, return data, logs and post-EndBlock root.

## Prepare the Go reference

Set `TARAXA_EVM` to a disposable checkout of the pinned Go revision with
its Go and RocksDB build dependencies available. From the Rustaxa root,
copy the [reference test](reference_test.go) into that checkout once.

```sh
cp crates/rustaxa-execution/tests/fixtures/dpos_parity/reference_test.go \
    "${TARAXA_EVM:?Set TARAXA_EVM first}/taraxa/state/contracts/tests/dpos/rustaxa_oracle_test.go"
```

## Generate one fixture

Choose one command block per run. Each creates a separate output directory.
Run the Rust comparison before switching to the other fixture.

The current-fork fixture exercises DPoS through CALL, CALLCODE and
DELEGATECALL with forwarding contracts.

```sh
export RUSTAXA_DPOS_ORACLE="$(mktemp -d)"
(cd "$TARAXA_EVM" && ORACLE_OUTPUT="$RUSTAXA_DPOS_ORACLE" \
    go test -count=1 ./taraxa/state/contracts/tests/dpos -run '^TestRustaxaReference$')
```

For historical replay, cross the Magnolia, Aspen, Ficus, Phalaenopsis,
Cornus and Cacti fork heights. This fixture checks both claim-all selectors
before and after the selector change, including ABI failures and escrow transfers.

```sh
export RUSTAXA_DPOS_ORACLE="$(mktemp -d)"
(cd "$TARAXA_EVM" && RUSTAXA_HISTORICAL_ORACLE_OUTPUT="$RUSTAXA_DPOS_ORACLE" \
    go test -count=1 ./taraxa/state/contracts/tests/dpos -run '^TestRustaxaHistorical$')
```

## Compare the retained states

Run the [Rust replay](../../../src/production_transition/tests/dpos_oracle.rs)
in the same shell. Leave `RUSTAXA_DPOS_METHODS` unset for full coverage.
A comma-separated list restricts the comparison to the named methods.

```sh
cargo test --locked -p rustaxa-execution --features production_integration_test \
    --lib imported_dpos_transactions_match_go_oracle -- --ignored --nocapture
```
