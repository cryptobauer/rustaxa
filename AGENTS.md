# Repository Guidelines

This repository contains the Taraxa Rust rewrite.

## Start a rewrite slice

Identify the behavior, its production caller, and the observable result that caller needs.
Trace one request from that caller to the Rust owner. Check adjacent crates, bridge APIs,
and shim-owned handles for existing implementations. Use the [rewrite plan](PLAN.md)
for subsystem ownership and the upstream sync procedure.

Choose one result the caller can consume. For repeated cases, take one representative
input through the real consumer before building more adapters or fixtures. When a
consumer still rejects the result, preserve the failed input and identify the missing
input or failed assumption. If the same check stays blocked, identify which rule
protects the data or product behavior, who owns it, and what would unblock the check.
Get that owner’s decision before changing the rule. Continue independent work that can produce an accepted result.

Keep one implementer responsible for a serial change and its integration. When parallel
work is authorized, give each participant a distinct output and name its consumer.
Resolve open protocol decisions before implementation. For independent review, provide
the revision, the expected behavior, the change, and the test evidence. For a long
run, retain the command output and exit status. Use completion or failure signals
where available and keep any required stop checks. At handoff, record the last accepted
result, evidence location, open decision, and next command in the existing task record.

## Compatibility and upstream code

- Keep `upstream-main` a clean mirror and `cpp-reference` buildable in pure C++
  mode. Rust production on `main` uses the single `RUSTAXA_ENABLE` composition.
- Route behavior through existing Rust implementations. Get task-owner approval for
  a blocker that requires C++ orchestration. Keep protocol decisions in Rust even
  when C++ logs the result. PBFT returns typed effects for transport and execution.
- A new shim requires a named external client that cannot use an existing adapter.
  Record its owner and deletion condition in the [bridge inventory](doc/consensus_bridge_shim_audit.md).
  Follow the overlay rules in the [architecture plan](PLAN.md#architecture-direction).
- Get task-owner approval before editing an upstream-owned header or source. Keep
  Rust routing in shim-owned files. Guard temporary upstream hooks and dependencies
  on main-only files with `#ifdef RUSTAXA_ENABLE`. Prefer an early return from
  the Rust branch. Restore the upstream file when the shim can own the route.
  Check `git diff upstream-main -- <original C++ paths>` before closeout.
- Fix rewrite-discovered defects in the Rust path and track the upstream issue.
  Keep gaps explicit in the shim. Production fallback requires task-owner approval.
- For approved temporary parity scaffolding that exposes legacy state to an overlay,
  mark the change from `private` to `protected` with a migration TODO. Declare
  and define each forwarded public method in the shim. Call the corresponding
  `<Class>Old` method explicitly and document the remaining work and removal condition.
- Preserve test expectations. Investigate divergence in the implementation or routing.
  Move coverage with its production owner as specified in the validation strategy.
  Document the purpose, inputs, outputs, invariants, and error or edge behavior of
  changed rewrite modules, public types, and public functions.

## Build and validate

Name the affected contract before selecting tests. Use native Rust tests for private invariants. For consensus
results and canonical bytes, use independent vectors or replay. Compare against C++ when the supported legacy
behavior defines the expected result. Exercise RPC and restart promises through the Rust-enabled node.
Use the [rewrite validation strategy](doc/rewrite_validation_strategy.md#choose-evidence-by-contract) to select
the evidence and the required tier. Run focused package and caller checks during
development. Run the applicable gates before closeout. Coordinate expensive repo-wide
or differential runs with the task owner unless already authorized.

- Run `make help` for targets and `make configure && make build` to build the daemon.
  Use 12 jobs for direct CMake builds (`cmake --build /build --target <target> --parallel 12`).
- Run `make rewrite-validate-fast` for the Rust checks. Address failures from the
  [pre-commit hook](.githooks/pre-commit).
- Run `make rewrite-validate-storage` for every storage-module change. If C++ storage
  behavior changes, also run the affected C++ tests. Add or update behavior coverage
  in the storage bridge, conformance runner, or affected suite.
- Use targeted C++ checks for routine shim changes. Run `check-static` for broad C++
  changes or pre-merge cleanup. Reconfigure if cppcheck was installed after configuration.

## Coding Style

- C++ follows `.clang-format` with Google base style and `ColumnLimit: 120`.
- Use C++20-compatible code and existing module boundaries in `libraries/*`.
- Prefer snake_case file names; keep new C++ tests named `*_test.cpp`.
- Rust code should preserve crate-local style, use explicit domain types at module boundaries, and keep codec/FFI wrappers separate from domain models.
- Keep hot-path storage and FinalChain code straightforward: avoid broad context structs, large traits, eager decoding, and unnecessary heap-backed abstractions.

## Rust Rewrite Design Rules

- Preserve named external C++ APIs unless the task explicitly changes the contract.
- Migrate internal callers to the native Rust owner. Keep approved external shims small.
- In Rust, use explicit struct composition plus narrow trait-based ports for domain dependencies.
- Define dependencies in domain crates as task-oriented traits; implement them in infrastructure crates.
- Prefer static dispatch for throughput-critical paths and trait objects only at wiring boundaries.
- Use `#[repr(transparent)]` newtypes for semantically distinct scalar values such as periods, block numbers, transaction positions, gas, and hashes.
- Keep domain models independent of wire/storage codecs. Put RLP and compatibility encoding under codec modules.
- Decode late, encode early, and preserve canonical bytes when repeated hashing or persistence would otherwise re-encode data.
- Keep CXX bridge payloads plain and stable, then convert to domain types inside Rust logic.

## Commit and PR Guidelines

- Use Conventional Commits: `<type>(<scope>)!: <subject>`.
- Allowed types: `feat`, `fix`, `refactor`, `test`, `docs`, `chore`, `build`, `perf`, `style`, `ci`.
- Mark breaking changes with `!` in the header or a `BREAKING CHANGE:` footer.
- Keep subjects imperative, lowercase-first, and without a trailing period.
- Branch rewrite work from `main`. Use `<type>/<short-description>` with lowercase, hyphen-separated words.
- Use `feat`, `fix`, `docs`, `refactor`, `test`, or `chore` for branch and PR types.
- Use `<type>: <short-description>` for PR titles, with an imperative verb, sentence case, and no final period.
- Write rewrite PR descriptions with `## What` and `## Why` sections.
- Link related issues when possible and ensure required CI/review gates pass before merge.
