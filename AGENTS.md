# Repository Guidelines

This repository builds the Rustaxa validator and bootnode with Cargo. The workspace manifest is `Cargo.toml`.

Before work, read the [README](README.md), the [architecture overview](docs/ARCHITECTURE.md), and [Gravity](docs/GRAVITY.md). Follow accepted architecture rules within their scope. For domain work, read the [glossary](docs/GLOSSARY.md) and use its binding definitions in code and documentation.

## Documentation

Keep the permanent document set small. Update the document that owns the subject. Keep the README current when entry points change and the architecture overview current when responsibilities or runtime paths change.

Before creating a permanent Markdown document or promoting a working document, obtain explicit user approval. Identify its readers, the information it will own, where its scope ends, and why an existing document cannot serve that purpose. Use an uppercase basename and the `.md` extension for permanent Markdown documents. Put project-wide documents at the repository root or directly under `docs/`. Keep component-specific guides beside their owner. When moving or renaming a document, update its links and all repository references in the same commit.

Document crate and module responsibilities, public contracts, invariants and failure modes where callers need them. Use comments for non-obvious reasons and safety requirements. Correct or remove stale claims and omit comments that repeat the code.

Keep working plans outside the repository unless the user explicitly approves versioning them with the code. Put approved plans in `docs/plans/` with lowercase filenames. Record each plan's scope, status, open work, completion or removal condition, and destination for lasting results.

Before retiring a plan, transfer accepted decisions to their owning document, preserve required evidence in tests or retained artifacts, and resolve or transfer open work. Keep links from permanent documents durable so readers can use them after a plan is retired.

## Historical references

- Use `origin/archive/pre-reset-main` to trace the Rust rewrite before the history reset on `main`. If the reference is missing, run `git fetch origin refs/heads/archive/pre-reset-main:refs/remotes/origin/archive/pre-reset-main`.
- Use `origin/archive/upstream-main` to check how the Taraxa team's C++ validator handled a specific case. If the reference is missing, run `git fetch origin refs/heads/archive/upstream-main:refs/remotes/origin/archive/upstream-main`.

Use archived implementations as evidence for the applicable version. Check the active contract before copying historical behavior.

## Changes and validation

Trace the change from the production caller to its owning crate. Check existing types, codecs, storage and startup paths before adding an interface. Use the [crate review checklist](docs/CODE_REVIEW.md) for the affected responsibilities.

- Preserve active consensus rules and canonical bytes until coordinated activation. Replay each historical period with its applicable rules.
- Maintain interoperability with supported peers. Keep supported stores readable or provide a tested migration. Preserve public results and errors unless an approved change defines how callers transition.
- Internal types, layouts and algorithms can change within these contracts.

Select checks by impact. Combine rows when several apply.

| Change | Evidence |
| --- | --- |
| Documentation | Check links, commands and examples against their owners. For Rustdoc, build with private items and run affected doctests. |
| Rust implementation | Test private invariants with `cargo test --locked -p <crate>`. Check callers and run `just check` for workspace coverage. |
| Consensus or protocol encoding | Compare independent vectors or replay, including activation boundaries where relevant. Preserve divergent inputs. |
| Public RPC, startup or restart | Build with `just build` and exercise the release validator through its public entry points. |
| Persistence or recovery | Interrupt publication, reopen matched stores and verify history and the next finalized period. |
| Performance | Compare the same workload, hardware and topology. Report finalized throughput and resource use where applicable. |
| Release | Follow the applicable [release qualification](docs/RELEASE_QUALIFICATION.md) cases. Record revision, commands and results for long runs. |

The [pre-commit hook](docs/BUILDING.md#development-checks) runs `just check` on the working tree. Count that run only for the same inputs. Run additional checks the hook does not cover.

The same engineering standards, compatibility requirements and validation criteria apply whether work is performed by one agent or multiple agents.

## Rust Design Rules

- Keep each Rust file under `crates/` at or below **20,000 bytes**, including tests and documentation. Agents need to read whole files. Split by responsibility before reaching the limit. Preserve useful documentation.
- Prefer direct composition. When a domain needs an interface across a dependency boundary or interchangeable implementations, let it own a narrow trait. Implement infrastructure adapters outside the domain.
- Choose the simplest dispatch that meets measured throughput needs. Use newtypes to prevent unit or identity mistakes. Use `#[repr(transparent)]` when layout compatibility is required.
- Keep domain decisions independent of storage and wire formats. Isolate compatibility encoding in codecs. Validate input before use and retain canonical bytes when hashing or persistence would otherwise repeat encoding.

## Commit and PR Guidelines

### Commit scope and verification

- Give each commit one purpose. When a task spans independent changes, decide how to split and order them before implementation.
- Separate unrelated refactoring, formatting, dependency updates and documentation from behavior changes and from each other. Include tests and contract documentation that explain or verify the change in the same commit.
- Keep commits small enough to review and revert independently. Split by responsibility where practical. Keep changes together when they must land together, even across crates.
- Put prerequisites first. Each revision must build, support testing and preserve behavior outside its stated purpose so `git bisect` can isolate regressions.
- Before each commit, inspect `git diff --cached` and exclude unrelated changes. Verify the staged revision with the applicable checks above. If other working tree changes could affect the result, run those checks on an isolated copy of the staged revision.

### Commit messages, branches and pull requests

- Use Conventional Commits with the form `<type>[(<scope>)][!]: <subject>`. Scope is optional. Reserve `!` for breaking changes. Mark each breaking change with `!` or a `BREAKING CHANGE:` footer.
- Allowed types for commits, branches and PRs are `feat`, `fix`, `refactor`, `test`, `docs`, `chore`, `build`, `perf`, `style`, and `ci`. Follow narrower host restrictions where applicable.
- State the purpose in an imperative, lowercase-first subject without a trailing period. Use the body to explain non-obvious motivation, constraints and trade-offs.
- Name branches `<type>/<short-description>` with lowercase, hyphen-separated words.
- Use `<type>: <short-description>` for PR titles, with an imperative verb, sentence case, and no final period.
- Link related issues when possible and ensure required CI/review gates pass before merge.
