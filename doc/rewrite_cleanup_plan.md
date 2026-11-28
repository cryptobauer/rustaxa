# Rust rewrite cleanup plan

Remove obsolete rewrite work, reduce the maintained C++ interface, and bring every authored source file under `rust/` to at most **20,000 bytes**. Keep consensus, wire, storage, RPC, and startup behavior verifiable throughout. Use [the rewrite roadmap](../PLAN.md) for product scope and [the validation strategy](rewrite_validation_strategy.md) to select tests. This plan tracks cleanup across sessions.

## Execution status

All six cleanup milestones are complete. Follow-up work is tracked in the [second-pass cleanup backlog](rewrite_cleanup_backlog.md). The remaining product decisions and baseline test failures are listed under [Open work and evidence](#open-work-and-evidence).

The source-size backlog fell from 117 to zero across 1,127 tracked source files. The largest source under `rust/` is 19,997 bytes. All 38 tracked JSON fixtures and the workspace lockfile retain their original bytes. No source path needs a size exemption. Run `make audit-rust-file-size` to repeat the measurement on the Git index.

The cleanup removed the separate Rust TODO list and consolidated the active rewrite roadmap. The inventory identified consumers for the tracked fixtures and validation scripts. No old project captures were found on the accessible artifact mount. After baseline comparison, seven temporary validation worktrees and their disposable outputs were retired (11.38 GiB gross). Verified patches and failure logs remain under the evidence root. The production light-history route now uses the existing Rust storage admin client. The scheduler now accepts the production owner directly. Its historical EVM adapter, C++ worker field, and unused Rust facade have been retired. Rust light nodes retain concrete state and continue startup when concrete-state pruning is requested. The task owner deferred deletion.

## Starting point

At commit `8d75b3bfd`, 117 tracked source files under `rust/` exceeded the limit. All 117 were Rust files. The 26 oversized JSON files are test data under crate test directories and can keep their original sizes. Cargo.lock, manifests, documentation, and other data are also outside the size rule. Recount at the start of each wave using Git blob sizes.

| Location | Files over limit | First investigation |
| --- | ---: | --- |
| rustaxa-consensus | 75 | Separate FinalChain behavior and tests first. Map PBFT service, manager, and network API callers before choosing their module boundaries. |
| rustaxa-evm | 14 | Group execution behavior and conformance cases by responsibility. |
| rustaxa-storage | 13 | Identify backend, codec, and bridge boundaries and their parity tests. |
| rustaxa-execution | 7 | Separate execution logic from observer test code. |
| rustaxa-types | 4 | Establish the origin of the large constants in native_code.rs. |
| rustaxa-bridge | 4 | Map generated C++ headers and linked symbols before splitting CXX definitions. |

The largest Rust source, `final_chain.rs`, was 1,557,680 bytes.

## Milestone 1 — Establish ownership and a deletion queue

- [x] Record the starting commit and available upstream and reference revisions. Use `git diff --name-status --find-renames upstream-main HEAD` and file history to identify rewrite additions inside mixed directories. Inspect submodule ownership separately. Limit removal to our additions.
- [x] Inventory tracked documents, scripts, fixtures, CI jobs, build targets, ignored outputs, untracked files, and project-specific persistent artifact directories. Check which mounts are available. Record inaccessible locations as pending.
- [x] For each candidate or reproducible group, record its path, producer, build/runtime/test consumers, unique evidence, proposed action, and verification command. Search CMake, Cargo, hooks, scripts, CI, documentation links, dynamic path construction, and fixture loaders.
- [x] Run the narrow existing checks for the first slice and record existing failures. Save detailed inventories and logs under `/home/devbox/artifacts/rustaxa-cleanup/<task>/`. Put the active queue and evidence pointers in the session record below.

**Exit when** each workstream has a bounded first slice with a known owner, consumer check, and validation target.

## Milestone 2 — Enforce the staged size rule

- [x] Add `scripts/check-staged-file-size` and a Make target. Call the target from the existing pre-commit hook before the Rust checks. Filter staged paths below `rust/` to source code, including test code. Cover the tracked source extensions `.rs`, `.cpp`, and `.hpp`. Measure Git index blobs in bytes. The reference estimates tokens at four bytes per token for display only. [Reference implementation](https://github.com/chrizpower/rustward/blob/main/scripts/check-staged-file-size)
- [x] Handle added, copied, modified, renamed, and type-changed paths with NUL-safe iteration. Skip deleted paths and gitlinks. Read attributes from the index. Permit exact-path `-token-limit` entries only for verified machine output. Record the generator and consumer. Check the provenance of embedded bytecode before exempting generated source.
- [x] Test 20,000 and 20,001 bytes, partial staging, spaces in paths, renames across the scope boundary, deletions, gitlinks, staged attribute changes, and untouched oversized files. Stage an oversized JSON fixture and lockfile to verify both pass without attributes. Report all failures with the path and staged size.
- [x] Provide an all-tracked-files audit using the same scope, attributes, and threshold. For CI, check changed blobs from the proposed commit while the backlog exists. A clean CI checkout has an empty staged diff. Enable full-tree enforcement after the backlog reaches zero.

**Exit when** the hook rejects an oversized staged edit, unrelated changes can still land, and CI catches the same violation.

## Milestone 3 — Remove stale information and artifacts

- [x] Reconcile PLAN.md, rust/TODO.md, doc/pbft, doc/evm_research, cutover notes, and developer instructions with current targets and callers. Keep one maintained source for each decision, open gap, validation command, and compatibility constraint. Remove completed session narratives and repair inbound links.
- [x] Keep the mechanically checked [bridge inventory](consensus_bridge_shim_audit.md) synchronized with its guard. Identify documents consumed as test input before editing them.
- [x] Delete superseded tracked captures, temporary runners, unused fixtures, and the scripts or CI steps that recreate them. Keep active parity fixtures at their original size. Re-run their consumers from a clean output directory.
- [x] Clear disposable external outputs by named batch after checking active runs, shared users, and recoverability. Obtain approval before irreversible removal of unique data. Record paths and reclaimed bytes. Preserve open failure evidence on persistent storage.

**Exit when** each candidate has been removed, retained for a named use, or assigned a specific unresolved dependency. Documentation links and retained replay commands work.

## Milestone 4 — Retire rewrite-only fallbacks and shims (complete)

- [x] Trace production startup, sync, consensus, finalization, and RPC from entry point to implementation. Start with the bridge inventory, libraries/app, and libraries/core_libs/consensus/src/application. Include factories, config projections, test scaffolds, build flags, and indirect calls. Locate actual adapters from build inputs. Historical shim directory names can be obsolete.
- [x] Retire the unreachable transaction order helper, direct FinalChain facade, two CXX payloads, and test fixture. Preserve the registered pure C++ test bodies and assertions.
- [x] Keep historical StateAPI and conformance adapters with named consumers and removal conditions in the [bridge inventory](consensus_bridge_shim_audit.md). The production scheduler and consensus-history admin operation use Rust owners.
- [x] Verify current-height block, balance, and receipt RPC through an unsafe cleanup request, a safe consensus-history cut, light startup, and reopen. Defer concrete-state deletion.
- [x] Review the approved original-file edits against `upstream-main`. The affected paths are `libraries/core_libs/CMakeLists.txt`, `tests/final_chain_test.cpp`, `tests/transaction_test.cpp`, and `libraries/plugin/light/src/light.cpp`. The original C++ ordering implementation is unchanged.
- [x] Build the daemon and both affected suites on `origin/cpp-reference` at `52dc668de` with Rust disabled. All 33 cases passed.

**Exit when** every remaining rewrite adapter has a named consumer and purpose, every temporary path has an owner and removal condition, and no silent production fallback remains.

## Milestone 5 — Split the Rust backlog by responsibility

- [x] Schedule independent crate waves from the table. First pilot the size rule on one small over-limit module. For each large source, inventory public items, internal dependencies, tests, and consumers. Remove proven dead code before moving live items. Keep mechanical moves and behavioral changes in separate review units.
- [x] Start FinalChain with a dedicated design and extraction slice. Identify cohesive units such as reads, finalization, execution, persistence, and behavior-specific tests from actual dependencies. Preserve public import paths through small module roots. Apply the same process independently to PBFT and networking.
- [x] For files too large for a single session, prepare independently checked extractions on a persistent worktree. Record the intermediate commit or working state and remaining bytes. Integrate the complete split once every touched file passes the staged rule. Leave the hook enabled.
- [x] Split tests by behavior and share setup where duplication obscures the cases. Keep independent expected outputs, canonical bytes, public APIs, CXX symbol ownership, and serialization order stable. Avoid new public visibility, include-file chains, and arbitrary numbered modules just to meet the limit.
- [x] Recount each crate after its wave. Check package formatting, lint, and tests plus affected bridge builds. For storage changes build and run rust_storage_tests. Use 12 jobs for direct CMake builds. For production routing changes require C++/Rust parity and a Rust-enabled subsystem or smoke test. Obtain approval before expensive differential or repo-wide gates.

**Exit when** the full index audit reports zero oversized authored source files and each generated exception has an exact path and verified origin.

## Milestone 6 — Verify and close

- [x] Run `make rewrite-validate-fast`, the full index audit, the hook regression cases, and both inventory guards. Build the seven selected C++ targets and compare failed tests against the baseline.
- [x] Run the pre-merge C++ static gate on the cleanup branch.
- [x] Compare the complete storage conformance transcripts from pure C++ and Rust-enabled builds of the same revision.
- [x] Review the final upstream-owned diff, active documentation links, generated exceptions, retained fixtures, and unresolved gaps. Record before/after oversized-file counts, retired adapters, deleted artifacts, and test evidence. Mark blocked items explicitly and leave their milestone open.

## Session ownership and handoff

Select an available model at the start of each session. Use a fast coding model for bounded implementation and tracing. Use a stronger reasoning model for design, parity analysis, and independent review. The role names below describe responsibilities. If a repository role pins an unavailable model, assign its brief to a general subagent with the selected model. Start subagents with a short brief and no inherited history. Specify the revision, owned paths, evidence needed, and acceptance check. Parallelize independent reads or disjoint edits. Give one owner the shared module root, CMake wiring, or CXX interface.

| Assignment | Role and reasoning effort | Deliverable |
| --- | --- | --- |
| Inventory and consumer tracing | code-mapper, medium | Candidate paths with callers, provenance, and uncertainty |
| Rust splits and size tooling | rust-engineer, medium | One bounded change and targeted tests |
| Shim and CMake removal | cpp-pro, medium | Call-site and build evidence in both affected modes |
| Large module or interface design | architect-reviewer or api-designer, high | Extraction order, dependency boundaries, compatibility checks |
| Consensus or state-transition parity | blockchain-engineer, high | Protocol invariants and differential cases for the slice |
| Independent deletion and regression review | reviewer, high | Findings on remaining callers, evidence loss, and validation gaps |

The lead selects one unchecked slice, checks branch state and prior evidence, assigns ownership, and integrates verified results. Update this record at each handoff. Keep detailed logs outside the repository. Check a box only after its exit evidence exists.

| Session / revision | Slice and state | Evidence / remaining work | Next action |
| --- | --- | --- | --- |
| Baseline / 8d75b3bfd | Inventory complete | `upstream-main` at a0e85fe31 and `origin/cpp-reference` at 52dc668de. The inventory covers 214 tracked documentation, script, data, CI, and build paths. | Consult the ownership decisions before removing any retained item. |
| 3436df8f0 through 7b1908ac8 | Crate splits and cleanup tooling | Nine size-gate regression cases passed. An independent audit found the same 2,253 Rust test function names and multiplicities across the eight crates. The integrated consensus suite passed 1,717 unit tests and six doctests with all features enabled. | Keep the full-tree CI gate active. |
| 96c309822, e5a9fe56a, and 21d96592d | Production history pruning and scheduler cleanup | Production history pruning uses the Rust admin owner. The CXX scheduler lost one EVM parameter and the historical-only Rust facade. Unused internal constructors and test helpers were removed. The hook guards verify 74 CXX functions and seven handles. | See the M4 closeout for the retired finalization facade and deferred concrete pruning. |
| Rust-enabled C++ validation | All seven selected targets built | Storage passed 4/4. The offline App passed nine scenarios including repeated history pruning. All three enabled StateAPI tests and the daemon version check passed. | Track the fixture failures below. |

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
