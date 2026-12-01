> Historical migration record. Current build and validation commands are in the [build guide](building.md).

# Rust rewrite cleanup plan

Remove obsolete rewrite work, reduce the maintained C++ interface, and bring every authored source file under `rust/` to at most **20,000 bytes**. Keep consensus, wire, storage, RPC, and startup behavior verifiable throughout. Use [the rewrite roadmap](../PLAN.md) for product scope and [the validation strategy](rewrite_validation_strategy.md) to select tests. This file records the first cleanup campaign.

## Execution status

All six cleanup milestones are complete. All 31 items from the second audit are closed. The [second-pass cleanup backlog](rewrite_cleanup_backlog.md#implementation-and-verification) records the changes and validation results. The remaining product decisions and baseline test failures are listed under [Open work and evidence](#open-work-and-evidence).

At the first closeout (`015d2b842`), the source-size backlog had fallen from 117 to zero across 1,127 tracked source files. The largest source under `rust/` was 19,997 bytes. All 38 tracked JSON fixtures and the workspace lockfile retained their original bytes. No source path needed a size exemption. Run `make audit-rust-file-size` to repeat the measurement on the Git index.

The cleanup removed the separate Rust TODO list and consolidated the active rewrite roadmap. The inventory identified consumers for the tracked fixtures and validation scripts. No old project captures were found on the accessible artifact mount. After baseline comparison, seven temporary validation worktrees and their disposable outputs were retired (11.38 GiB gross). Verified patches and failure logs remain under the evidence root. The production light-history route now uses the existing Rust storage admin client. The scheduler now accepts the production owner directly. Its historical EVM adapter, C++ worker field, and unused Rust facade have been retired. Rust light nodes retain concrete state and continue startup when concrete-state pruning is requested. The task owner deferred deletion.

## Completed milestones

| Milestone | Result |
| --- | --- |
| 1. Inventory | Classified tracked rewrite additions, retained fixtures and external evidence at `8d75b3bfd`. |
| 2. Size enforcement | Staged and full-index checks enforce 20,000 bytes per authored source under `rust/`. Nine hook regression cases cover staging and exclusions. |
| 3. Documentation and artifacts | Consolidated the roadmap and retired verified disposable worktrees and outputs. |
| 4. Production routing | Retired unused finalization and scheduler adapters. Verified current-height RPC through light startup and restart. |
| 5. Rust source splits | Cleared all 117 oversized Rust files. Tests and JSON fixtures retained their original coverage and provenance. |
| 6. Pre-merge validation | Completed the storage differential and C++ static checks. |

The detailed assignments, per-crate baseline and batch history are in the version of this file at `015d2b842`.

### Milestone 4 closeout

Rust light startup logs when concrete-state pruning is unavailable and keeps serving requests. Consensus-history cleanup can remove expired periods and reverse indexes. It skips a request that would delete the current head, the required PBFT replay window, recovery anchors, live DAG levels, or adaptive sortition samples. A successful cut retains the sparse timing checkpoint required by the next certificate.

The offline App finalized four periods, retained period 2 when an unsafe cut requested its deletion, and removed period 1 with a safe cut. The Ethereum RPC handlers returned the expected block hash, funded account balance, and transaction receipt at the head. The test checked block and balance by both `latest` and `0x4`, then repeated the reads after cleanup, light startup, and reopen. The integrated build included the ordering fix. All nine offline App scenarios, all four Rust storage bridge tests, and 1,725 all-feature consensus unit tests passed. A separate run without the ordering changes also passed the App and bridge checks. After reopening its RocksDB store, period 1 had no period data and still held the timing checkpoint of 1,500.

The finalization adapter deletion reduced the bridge inventory to 73 CXX functions, 120 carrier types, and seven handles. Both boundary guards passed. The committed tests retain the pure C++ assertions and keep historical StateAPI operations with live fixture callers.

### Milestone 6 closeout

The first full storage differential exposed a missing public include path. The generated Rust bridge header includes a native configuration header. The imported CMake target now exports that header directory to all consumers.

On `987edc8d1`, `scripts/storage_conformance_diff.sh` passed with separate Release builds of the pure C++ and Rust-enabled runners and no compiler include override. Both JSON transcripts contained all 52 expected observations in source order and matched byte for byte (2,984 bytes each). The cases cover metadata, DAG, PBFT, transactions, and FinalChain storage. All four Rust storage bridge tests also passed. The transcripts, hashes, command, and build logs are under `m6-closeout/storage/`.

The Rust-enabled pre-merge target `cmake --build /build --target check-static --parallel 12` passed with the bridge fix. Cppcheck 2.17.1 checked all 177 translation units selected by the target under `libraries/` and `programs/`. This checkout disables the CMake clang-format target. A separate clang-format 19 check passed on the changed lines in all seven modified C++ files since `8d75b3bfd`. The commands and coverage log are under `m6-closeout/static/`.

### Open work and evidence

- **Transaction ordering, completed separately in `980025e73`.** Rust applies the C++ sender and nonce rule to included transactions before execution, period encoding, and sync validation. For DAG input `[A2, B1, A1]`, both implementations published `[B1, A1, A2]` with identical period bytes, receipts, and transaction, receipt, and state roots. A fresh Rust owner ingested and published the C++ period. The signed inputs and C++ period are in `rust/crates/rustaxa-consensus/tests/fixtures/finalization_order/`.
- **Deferred product work, concrete-state pruning.** The task owner permits changes to historical retention. A future state-pruning implementation must preserve current-height RPC through restart. Historical StateAPI prune remains for fixture coverage of staged execution and poisoned owners.
- **Pure C++ cleanup-branch check.** Both affected targets built after a Rust-only include was moved under its build guard. Transaction passed all 17 tests. FinalChain passed 54 and skipped two. Its malformed-slashing-proof death test expected termination and the child finalized normally. Compiling the original test from `8d75b3bfd` against the same pure C++ libraries reproduced the failure. The reference branch has a different suite and passed its gate.
- **Known C++ fixture failures.** At both the cleanup baseline and the integrated revision, the same eight cases stop before reaching Rust because the RPC fixture supplies neither an HTTP port nor a WebSocket port. The Rust-enabled consensus suite passed 14/15, focused network cases passed 1/4, and focused RPC cases passed 43/47. The rebuild fixture also expects fresh startup and paired-store rebuild. The current production entry requires an existing qualified store pair. Preserve the assertions until the task owner resolves this contract.

The persistent evidence root is `/home/devbox/artifacts/rustaxa-cleanup/`. The ownership decisions and fixture map are in `ownership-and-docs/`. Runtime routes and retained adapters are in `routing-m4/routing-audit.md`. Tier 2 commands and exits are in `m5-native-session/tier2-results.txt`. Scheduler validation after adapter removal is in `routing-m4/scheduler-arm/`. The isolated baseline comparison is in `baseline-cpp-triage-8d75b3bfd/comparison.txt`. Per-batch hook logs and the integrated consensus results are in `cleanup-validation/`.

M4 reference and cleanup-branch C++ results are in `pure-cpp-reference/ctest.log` and `pure-cpp-cleanup/ctest.log`. The legacy death-test baseline is in `pure-cpp-cleanup/death-test-baseline/run.log`. The integrated App and bridge logs are in `m4-closeout/`. Focused storage and consensus checks are in `light-history-retention/`.
