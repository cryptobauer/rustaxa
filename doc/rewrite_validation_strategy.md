# Rewrite Validation Strategy

This document is the source of truth for validating Rust rewrite work. Use it with the ownership boundaries in
`PLAN.md`, the live bridge inventory, and the repeatable Makefile targets in the repository root.

The default rule for existing and new rewrites is:

- deterministic behavior needs C++ vs Rust parity validation before production routing
- runtime-facing rewrites also need a Rust-enabled smoke test or subsystem test
- existing rewrite gaps are not retroactive blockers, but the gap must be documented and backfilled when the area is
  touched

## Define the acceptance check

Choose the smallest check at the boundary where the claim could fail. Name the caller,
input, expected observation, and reference. Use the tiers below for closeout. For
example, an execution test can prove a refund calculation. A claim about a historical
receipt also requires a read through the public caller after the stores reopen.

- For repeated cases under one contract, run a complete case through the consumer,
  replay previously accepted cases through the shared implementation, and include a
  case the consumer must reject. Check that the intended tests actually ran.
- For compatibility, use an independent reference with the applicable rules and
  input state. If instrumentation changes the reference output, compare it with an
  unmodified run and identify the affected observations. Expected writes belong in
  assertions. The implementation must produce them from the input.
- For a protocol correction, capture the historical result first. Record the
  authorized behavior and activation condition. Exercise both sides of the boundary
  through the production caller, including the next operation after a rejection.
- For a long or scarce run, check that the required inputs exist, that the consumer
  can read a representative complete input, and that the build and output fit the
  available storage. Preserve original captures and failed occurrences. Use private
  working copies for tests that can write or clean up state.
- To reuse expensive evidence, identify the tested revision and local changes,
  effective build features, generated inputs, binary, reference, and fixture or store
  identity relevant to the claim. Compare those dependencies with the proposed build.
  Rerun affected checks when a dependency changed or its identity is unknown. Keep
  the command, exit status, matched cases, and raw output with the result. State which
  behavior the result covers and which inputs or release conditions remain open.

## Validation Tiers

### Tier 1: Fast Per-Change Gate

Run this tier for every implementation slice. It is sufficient by itself only for narrow Rust changes that do not alter
production authority, subsystem state, a bridge/shim route, or runtime-facing behavior; use it as the base for every
broader tier.

- Rust formatting, linting, and tests for Rust changes:

  ```bash
  make rewrite-validate-fast
  ```

- `git diff --check` for whitespace and conflict-marker mistakes.
- Affected C++ unit tests when touched C++ behavior has user-visible or deterministic effects.

`make rewrite-validate-fast` runs:

```bash
python3 scripts/test_storage_conformance_compare.py
cargo fmt --manifest-path rust/Cargo.toml --all --check
cargo clippy --manifest-path rust/Cargo.toml
cargo test --manifest-path rust/Cargo.toml
make rewrite-storage-boundary-guard
make rewrite-bridge-inventory-guard
git diff --check
```

The pre-commit hook also runs `make check-staged-whitespace` to validate the index, including partially staged files.
After a change to these Make gates, the intersection helpers, or the hook, run `python3 tests/scripts/test_rewrite_gates.py`.

The bridge inventory guard checks live CXX handles, bridge modules, shim directories, and their audit rows. Like the
storage boundary guard, it is a structural regression check rather than proof of behavioral parity or successful
production routing.

### Tier 2: Subsystem Gate

Use this tier when a rewrite changes a deterministic subsystem boundary, a C++ shim route, or runtime-facing behavior.

Before reporting a Rust-enabled CMake gate, inspect `/build/CMakeCache.txt` (or the selected `BUILD_OUTPUT_DIR`) and
verify `RUSTAXA_ENABLE:BOOL=ON`. Prefer `make configure` for the supported production composition. The master option is
the only supported topology switch: `ON` selects the complete Rust rewrite composition and `OFF` selects the pure-C++
reference composition. Record the master cache option with the validation evidence.

Storage:

```bash
make rewrite-validate-storage
```

This builds and runs `rust_storage_tests`. Escalate larger or broad storage changes to the Tier 3 storage conformance
target below.

Consensus:

```bash
make rewrite-validate-consensus
```

This runs the fast Rust gate and every suite in `REWRITE_CONSENSUS_TESTS`. The target requires
`RUSTAXA_ENABLE=ON` and stops when a build or test fails. The `network_test` suite includes
`NetworkTest.rust_mode_consensus_lifecycle_and_pbft_sync_via_query_client` for the application lifecycle and PBFT sync.
Native Rust tests cover insufficient certificate weight in `pbft::sync::tests::cert_vote_bundle_rejects_bad_shape_and_threshold`.
The pure-C++ configuration retains the legacy PBFT manager, chain, vote, and rewards tests.

For FinalChain, run the fast gate, `rust_consensus_tests`, `state_api_test`, `rpc_test`, the CLI check, and the
startup check with:

```bash
make rewrite-validate-final-chain
```

The pure-C++ parity gate runs the reference `final_chain_test`.

For a binary load and CLI check, use `make rewrite-validate-smoke`. It builds `taraxad` and runs
`taraxad --version`.

For startup coverage, configure the Rust build with `RUSTAXA_APP_OFFLINE_TEST=ON` and run
`make rewrite-validate-startup`. The offline App fixture opens a qualified store in a temporary directory and
reads the current head. The test has a 60-second timeout.

VDF:

- Run Rust workspace tests for crate-level behavior.
- Run the C++ bridge tests when bridge payloads or C++ routing changes.
- Add parity fixtures before routing externally visible deterministic VDF behavior through Rust.

Network and transport:

- For message inspection, admission, dispatch, queueing, peer decisions, or typed egress effects, run Rust unit tests for
  every affected packet kind plus canonical-byte/golden-vector or focused C++ boundary parity.
- Run `make rewrite-validate-consensus` when a network route feeds consensus state or effects.
- Exercise the affected tarcap handler/transport boundary and effect ordering without moving physical socket, peer, or
  packet-wrapping mechanics into consensus tests.
- Treat application-owned network pipeline routing as production authority: require Tier 3 full-node/CTest and Python
  integration coverage for affected sync, gossip, disconnect, or finalization behavior.

Execution orchestration:

- For FinalChain/EVM request planning, canonical payloads, result validation, commit ordering, recovery, publication,
  or public query routing, run Rust unit tests, `make rewrite-validate-final-chain`, focused `state_api_test`/`rpc_test`
  coverage, and the pure-C++ `final_chain_test` parity gate when legacy behavior is claimed.
- Exercise the production Rust execution owner with its paired stores. Validate CXX request/result conversion and
  error mapping separately from native execution and publication.
- Treat an execution-authority cutover as Tier 3. Use current-source parity where deterministic legacy behavior is
  claimed, plus full-node or Python integration coverage when finalization, receipts, recovery, or RPC behavior changes.

Bridge and shim contraction:

- Run the fast gate so both structural guards execute, then run every subsystem gate affected by migrated callers.
- Prove the last production caller moved and that every retained adapter has a named client, classification, and deletion
  condition in `doc/consensus_bridge_shim_audit.md`.
- Record measured changes to bridge/shim lines, CXX functions and carriers, handles, shim directories, flags, partial
  factories, compatibility constructors, and production/test callers. A passing inventory guard proves inventory
  consistency only; it does not prove the removed facade's behavior was replaced.
- When compatibility-only tests are removed, identify the native behavior tests and focused ABI/conversion tests that
  replace them.
- When module flags, source selection, overlays, constructors, or upstream-owned C++ intersections change, validate both
  the Rust-enabled route and the all-Rust-disabled pure-C++ route.

### Tier 3: Expensive Production-Authority and Pre-Merge Gate

Use this tier for every production-authority cutover and for broad, shared, cross-subsystem, upstream-sync, C++
intersection, or otherwise high-risk rewrite changes.

- Full CTest:

  ```bash
  cd /build/tests && ctest --output-on-failure
  ```

- Python integration tests when RPC, node sync, finalization, consensus runtime, or node startup behavior changes:

  ```bash
  cd tests/py && ./run.sh -s --tb=short
  ```

- C++/Rust storage differential when storage behavior changes broadly or a larger storage refactor requires full
  conformance coverage:

  ```bash
  make rewrite-validate-storage-conformance
  ```

  This target runs the Tier 2 storage bridge tests first, then `scripts/storage_conformance_diff.sh`. The differential is
  a regular Tier 3 gate. A task owner's standing authorization to run warranted Tier 3 validation includes this script;
  no separate script-specific approval is required. Without standing Tier 3 authorization, coordinate before running
  it as required by the repository guidelines.

  The script locks the build root to serialize builds that share it. It saves each run in a private `run.*`
  directory. Set `STORAGE_CONFORMANCE_OUTPUT_ROOT` to select the parent directory. With an explicit build root,
  the default parent is `<build-root>/out`. Otherwise it is `~/artifacts/rustaxa-cleanup/storage-conformance`.
  The version 1 comparator requires all 52 observation keys from each mode and compares their values in any order.

- Current-source FinalChain C++/Rust parity for any DPoS, slashing, receipt, or persisted-state method family that claims
  legacy parity:

  ```bash
  make rewrite-validate-final-chain-parity
  ```

  This composite gate runs the Tier 2 FinalChain target first, then configures the same source tree in an isolated
  all-Rustaxa-disabled pure-C++ build, builds `final_chain_test` with 12 jobs, and runs all focused
`FinalChainTest.native_dpos_*` fixtures followed by the complete suite. The reusable pure-C++ build defaults to
`/tmp/rustaxa-final-chain-pure-cpp`; override `FINAL_CHAIN_CPP_BUILD_ROOT` only with another isolated absolute path.
  This is the regular Tier 3 differential for current-source FinalChain method, receipt, and persisted-state parity
  claims. Standing Tier 3 authorization includes the underlying script, so do not request separate approval when this
  gate is required. The script enforces the pure-C++ leg, but the caller must first verify that the Tier 2 build has
  `RUSTAXA_ENABLE` set to `ON`; otherwise the result may be
  C++ compared with C++ and must not be reported as Rust/C++ parity.

- Concrete-root deployment and recovery evidence:

  ```bash
  make rewrite-validate-e02
  ```

  This target runs the FinalChain differential and the Python concrete-root recovery test. The Python scenarios
  require fresh bootstrap and `--rebuild-db`. The current Rust production entry point requires existing qualified
  stores and rejects rebuild mode. Record this coverage gap for work that changes bootstrap or migration.
  For restart of an existing qualified pair, follow the [EVM cutover validation](evm_cutover_validation.md).

- Pure C++ validation on `cpp-reference` for upstream sync work or C++ intersection changes. Use the repository
  intersection helpers to identify and carry the smallest applicable upstream-owned change, verify the staged patch,
  and run the required all-Rust-disabled build and tests on `cpp-reference`. A Rust-enabled result on `main` does not
  substitute for this gate.

## Correctness Rules

Differential parity is the default for deterministic rewrite surfaces. This includes:

- storage reads and writes
- codecs and canonical byte encodings
- DAG ordering
- vote aggregation
- PBFT chain state
- transaction ordering
- rewards calculations
- pillar encoding

New Rust production routing requires:

- Rust unit coverage for the moved logic
- a C++ vs Rust parity fixture, transcript, or conformance check for externally visible deterministic behavior
- a Rust-enabled subsystem test plus an actual bounded startup/full-node or Python integration test when the code runs
  during node startup, sync, consensus, finalization, or RPC handling; the `taraxad --version` link/CLI smoke is not
  startup evidence

C++ tests may be disabled, removed, or retargeted when they block retiring legacy C++ behavior, old object
materialization, or shim scaffolding. That is acceptable only after equivalent or stronger Rust module coverage exists for
the behavior that moved. If parity depends on the CXX bridge, bridge-level Rust tests or focused Rust-enabled shim tests
must replace the lost C++ signal. Closeout notes or change records must state why the old C++ test no longer describes
target Rust-mode behavior.

Tests do not justify retaining a production CXX export, compatibility constructor, partial-service factory, or
manager-shaped shim. Move behavioral coverage to the native owner and retain only focused ABI, conversion, lifetime,
error-mapping, or explicitly allowlisted conformance coverage at the bridge. Validate deletion by combining last-caller
searches, bridge inventory checks, feature-on subsystem tests, and the pure-C++ route when source selection changes.

For consensus work, unresolved work and parity gaps belong in the normal issue/roadmap process. The applicable
validation tiers and composite gates live in this document. Detailed edge cases should live beside the owning Rust
module tests, bridge fixtures, or focused C++ suite. Do not preserve a separate pre-routing checklist after a route has
landed; when a touched behavior still lacks a reusable parity fixture, record that concrete gap and add the fixture
before changing production authority.

Temporary Rust shim defaults must be tracked and tested as explicit temporary behavior. They should not be hidden by
delegation to legacy C++ implementation paths.

For storage-retirement work, `make rewrite-storage-boundary-guard` is a regression guard for newly added Rust-mode C++
storage routes. A passing guard means the current diff did not introduce unreviewed `DbStorage`, `db_`, C++ batch,
`rustStorage`, or `rustBatchId` usage outside allowlisted compatibility areas. It does not mean all pre-existing
`BridgeStorage` or `DbStorage` routes have been eliminated; actionable removal work and debt belong in the normal
issue/roadmap process, live classifications and deletion conditions belong in `doc/consensus_bridge_shim_audit.md`, and
elimination must be verified by targeted call-site searches.

For post-migration consensus storage cleanup, use the guard plus targeted audits for `DbStorage`, `db_->`, `getDB()`,
`rustStorage`, `createWriteBatch`, `commitWriteBatch`, `rustBatchId`, bridge-batch appenders, and direct FinalChain
DPoS/account fact reads from consensus consumers. Remaining Rust-mode C++ storage references must be classified as one
of: storage-shim internals and tests, marked query compatibility, marked network/tarcap compatibility, FinalChain/EVM
boundary work, temporary sidecar/API materialization, or app/admin lifecycle behavior. Unclassified production consensus
references are rewrite blockers and should move to Rust-owned storage runtimes before closeout.

## Choosing The Narrowest Tier

Before closing rewrite work, choose the narrowest validation tier that covers the behavior changed:

- Tier 1 is enough for local Rust-only model, helper, or codec changes that do not route production behavior.
- Tier 2 is required for subsystem state changes, bridge/shim routing changes, and deterministic behavior that can be
  compared to C++.
- Tier 3 is required for every production-authority cutover, broad runtime behavior, upstream sync, C++ intersection
  changes, and changes that cross subsystem boundaries.

When in doubt, document the residual validation gap in the closeout notes and run the next broader tier.
