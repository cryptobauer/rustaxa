# Rust rewrite cleanup plan

Remove obsolete rewrite work, reduce the maintained C++ interface, and bring every authored source file under `rust/` to at most **20,000 bytes**. Keep consensus, wire, storage, RPC, and startup behavior verifiable throughout. Use [the rewrite roadmap](../PLAN.md) for product scope and [the validation strategy](rewrite_validation_strategy.md) to select tests. This plan tracks cleanup across sessions.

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

- [ ] Record the starting commit and available upstream and reference revisions. Use `git diff --name-status --find-renames upstream-main HEAD` and file history to identify rewrite additions inside mixed directories. Inspect submodule ownership separately. Limit removal to our additions.
- [ ] Inventory tracked documents, scripts, fixtures, CI jobs, build targets, ignored outputs, untracked files, and project-specific persistent artifact directories. Check which mounts are available. Record inaccessible locations as pending.
- [ ] For each candidate or reproducible group, record its path, producer, build/runtime/test consumers, unique evidence, proposed action, and verification command. Search CMake, Cargo, hooks, scripts, CI, documentation links, dynamic path construction, and fixture loaders.
- [ ] Run the narrow existing checks for the first slice and record existing failures. Save detailed inventories and logs under `/home/devbox/artifacts/rustaxa-cleanup/<task>/`. Put the active queue and evidence pointers in the session record below.

**Exit when** each workstream has a bounded first slice with a known owner, consumer check, and validation target.

## Milestone 2 — Enforce the staged size rule

- [ ] Add `scripts/check-staged-file-size` and a Make target. Call the target from the existing pre-commit hook before the Rust checks. Filter staged paths below `rust/` to source code, including test code. Cover the tracked source extensions `.rs`, `.cpp`, and `.hpp`. Measure Git index blobs in bytes. The reference estimates tokens at four bytes per token for display only. [Reference implementation](https://github.com/chrizpower/rustward/blob/main/scripts/check-staged-file-size)
- [ ] Handle added, copied, modified, renamed, and type-changed paths with NUL-safe iteration. Skip deleted paths and gitlinks. Read attributes from the index. Permit exact-path `-token-limit` entries only for verified machine output. Record the generator and consumer. Check the provenance of embedded bytecode before exempting generated source.
- [ ] Test 20,000 and 20,001 bytes, partial staging, spaces in paths, renames across the scope boundary, deletions, gitlinks, staged attribute changes, and untouched oversized files. Stage an oversized JSON fixture and lockfile to verify both pass without attributes. Report all failures with the path and staged size.
- [ ] Provide an all-tracked-files audit using the same scope, attributes, and threshold. For CI, check changed blobs from the proposed commit while the backlog exists. A clean CI checkout has an empty staged diff. Enable full-tree enforcement after the backlog reaches zero.

**Exit when** the hook rejects an oversized staged edit, unrelated changes can still land, and CI catches the same violation.

## Milestone 3 — Remove stale information and artifacts

- [ ] Reconcile PLAN.md, rust/TODO.md, doc/pbft, doc/evm_research, cutover notes, and developer instructions with current targets and callers. Keep one maintained source for each decision, open gap, validation command, and compatibility constraint. Remove completed session narratives and repair inbound links.
- [ ] Keep the mechanically checked [bridge inventory](consensus_bridge_shim_audit.md) synchronized with its guard. Identify documents consumed as test input before editing them.
- [ ] Delete superseded tracked captures, temporary runners, unused fixtures, and the scripts or CI steps that recreate them. Keep active parity fixtures at their original size. Re-run their consumers from a clean output directory.
- [ ] Clear disposable external outputs by named batch after checking active runs, shared users, and recoverability. Obtain approval before irreversible removal of unique data. Record paths and reclaimed bytes. Preserve open failure evidence on persistent storage.

**Exit when** each candidate has been removed, retained for a named use, or assigned a specific unresolved dependency. Documentation links and retained replay commands work.

## Milestone 4 — Retire rewrite-only fallbacks and shims

- [ ] Trace production startup, sync, consensus, finalization, and RPC from entry point to implementation. Start with the bridge inventory, libraries/app, and libraries/core_libs/consensus/src/application. Include factories, config projections, test scaffolds, build flags, and indirect calls. Locate actual adapters from build inputs. Historical shim directory names can be obsolete.
- [ ] For each legacy call, identify its Rust equivalent, remaining callers, reference-mode use, and parity proof. Remove unreachable adapters first. When Rust already owns the behavior, route the caller to its existing Rust handle. Remove obsolete bridge payloads, wrappers, targets, and switches in the same slice.
- [ ] For live fallback behavior without a Rust equivalent, track the missing operation and its callers. Port it and prove parity before retiring the production path. Keep required external transport and execution effects explicit. Give each remaining parity scaffold a deletion condition.
- [ ] Run the inventory guard and affected Rust, C++, and node checks. Review original C++ path diffs against upstream-main. Preserve the pure C++ reference build and get task-owner approval for original-file exceptions.

**Exit when** every remaining rewrite adapter has a named consumer and purpose, every temporary path has an owner and removal condition, and no silent production fallback remains.

## Milestone 5 — Split the Rust backlog by responsibility

- [ ] Schedule independent crate waves from the table. First pilot the size rule on one small over-limit module. For each large source, inventory public items, internal dependencies, tests, and consumers. Remove proven dead code before moving live items. Keep mechanical moves and behavioral changes in separate review units.
- [ ] Start FinalChain with a dedicated design and extraction slice. Identify cohesive units such as reads, finalization, execution, persistence, and behavior-specific tests from actual dependencies. Preserve public import paths through small module roots. Apply the same process independently to PBFT and networking.
- [ ] For files too large for a single session, prepare independently checked extractions on a persistent worktree. Record the intermediate commit or working state and remaining bytes. Integrate the complete split once every touched file passes the staged rule. Leave the hook enabled.
- [ ] Split tests by behavior and share setup where duplication obscures the cases. Keep independent expected outputs, canonical bytes, public APIs, CXX symbol ownership, and serialization order stable. Avoid new public visibility, include-file chains, and arbitrary numbered modules just to meet the limit.
- [ ] Recount each crate after its wave. Check package formatting, lint, and tests plus affected bridge builds. For storage changes build and run rust_storage_tests. Use 12 jobs for direct CMake builds. For production routing changes require C++/Rust parity and a Rust-enabled subsystem or smoke test. Obtain approval before expensive differential or repo-wide gates.

**Exit when** the full index audit reports zero oversized authored source files and each generated exception has an exact path and verified origin.

## Milestone 6 — Verify and close

- [ ] Run make rewrite-validate-fast, the size audit, the hook regression cases, and affected inventory guards. Confirm builds and tests through normal entry points. Run the applicable pre-merge C++ static and reference-mode gates with the required approval.
- [ ] Review the final upstream-owned diff, active documentation links, generated exceptions, retained fixtures, and unresolved gaps. Record before/after oversized-file counts, retired adapters, deleted artifacts, and test evidence. Mark blocked items explicitly and leave their milestone open.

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
| Planning / 8d75b3bfd | Initial size count complete | Git tree baseline above. Artifact provenance and fallback reachability still need inspection. | M1 inventory and M2 staged-check pilot can start independently. |
