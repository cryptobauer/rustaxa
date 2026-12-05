# Repository Guidelines

This repository builds the Rustaxa validator and bootnode with Cargo. The workspace manifest is `Cargo.toml`.

## Historical references

- Use `origin/archive/pre-reset-main` to trace the Rust rewrite before the history reset on `main`.
- Use `origin/upstream-main` to check how the Taraxa team's C++ validator handled a specific case.

## Changes and validation

Trace the requested behavior from the production caller to its owning crate. Check existing domain types, wire codecs, storage repositories, and startup paths before adding an interface. Keep one implementer responsible for integration. Preserve canonical bytes, persisted state, and caller-visible errors unless the task changes the contract.

Use native Rust tests for private invariants. Use independent vectors or replay for consensus and protocol bytes. Exercise public RPC, startup, and restart changes through the release validator. Preserve the failing input when a compatibility check diverges. Record the revision, command and result for a long run.

Run `just check` for formatting, Clippy and workspace tests. Use `cargo test --locked -p <crate>` for focused checks. Run `just build` to build the release validator. See [build instructions](docs/building.md) and [release qualification](docs/evm_cutover_validation.md).

## Rust Design Rules

- In Rust, use explicit struct composition plus narrow trait-based ports for domain dependencies.
- Define dependencies in domain crates as task-oriented traits; implement them in infrastructure crates.
- Prefer static dispatch for throughput-critical paths and trait objects only at wiring boundaries.
- Use `#[repr(transparent)]` newtypes for semantically distinct scalar values such as periods, block numbers, transaction positions, gas, and hashes.
- Keep domain models independent of wire/storage codecs. Put RLP and compatibility encoding under codec modules.
- Decode late, encode early, and preserve canonical bytes when repeated hashing or persistence would otherwise re-encode data.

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
