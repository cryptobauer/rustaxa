# rustaxa-config review

The review covers the 32 files tracked at `d26e54cb7`. The production path starts at the daemon's `App::resolveCommand`. Rust parses the arguments, reads the selected operator files, validates the effective settings and prepares any file edits. For example, an explicit `--data-dir` overrides the TOML data path. The resulting path reaches the host, the consensus database and the FinalChain state database. Node startup transfers the ordered keys and the selected configuration to their consumers. The config command commits the requested files and exits.

## Coverage

Paths are relative to `rust/crates/rustaxa-config`. Finding IDs refer to the decisions below.

| Baseline paths | Consumer and disposition |
| --- | --- |
| `Cargo.toml`, `build.rs`, `src/lib.rs` | C01. The daemon and Rust execution share the selected configuration through CXX. Retain the owned snapshot, private construction, native fixture feature and build inputs. |
| `src/arguments.rs`, `src/maintenance.rs`, `src/utility.rs`, `src/passwd_home.rs` | C02. Trace command precedence and read or removal of selected paths. Keep utility dispatch before passwd lookup and file access. Retain the bounded buffer lifetime around the reentrant passwd lookup. |
| `src/genesis/presets.rs`, `src/node_profiles.rs`, `src/node_profiles/{mainnet,testnet,devnet,default,logging}.toml` | C03. Combine network selection in `src/presets.rs`. Retain the four embedded operator templates, shared logging settings and independent comparisons with the native JSON documents. |
| `src/genesis.rs`, `src/genesis/{forks,input,tests}.rs` | C04, C09. Trace file selection, fork refresh, signature verification, genesis RLP, DAG hash and storage identity. Keep typed integer, amount and fixed-width byte validation. |
| `src/operator_files.rs`, `src/operator_files/writes.rs`, `src/toml_rows.rs` | C04, C05, C06. Trace generated and existing inputs through staging, replacement and recovery. Keep TOML comments and scalar spelling when values are unchanged. |
| `src/wallet.rs`, `src/wallet/tests.rs` | C01, C05. Keep key generation, key-pair checks, ordered identities, diagnostics and preservation of unrelated wallet fields. |
| `src/node_settings.rs`, `src/logging.rs`, `src/network.rs`, `src/network/tests.rs`, `src/services.rs` | C07. Trace CLI overrides through persisted TOML and host projection. Keep port and thread validation, boot node order, plugin selection and reload acknowledgement after successful sink installation. |
| `src/host_startup.rs`, `src/host_startup/tests.rs`, `src/startup_snapshot.rs`, `src/startup_snapshot/tests.rs` | C08, C09. Trace mutable argument buffers through CXX and the validated immutable snapshot through consensus, FinalChain and transaction admission. Keep separate DAG and storage identities, account order and native unsigned arithmetic. |

## Decisions and checks

- **C01 — Build and bridge.** Limit the config crate's k256 features to ECDSA, standard-library support and precomputed tables. Other workspace crates can still enable additional features. Preserve the CXX payload types and their generated Clone implementations. The build script tracks the bridge and its feature-gated native fixture sources.
- **C02 — CLI parser.** Use one match for scalar options and reuse the operand buffer between options. The command keeps its own operands until help and version precedence is known. Tests cover conflicting selectors, arity, unknown options and error order.
- **C03 — Network presets.** Select node and genesis templates from one table. Custom chains use the default templates with the requested chain ID. Compare generated TOML with the upstream operator settings and check peer and worker defaults at three CPU counts.
- **C04 — Genesis and storage identity.** Prepare the preset once. An existing file selects its own chain, and the embedded preset supplies its fork schedule. Decode the signed DAG gas estimate and calculate annual block count with the native 32-bit block-time arithmetic. Reject a zero divisor. Enforce the native selector's 32-bit limit on file chain IDs. Four complete native RLP fixtures and additional native hashes cover these decisions. The gas field accepts the native boolean and in-range numeric conversions. Rust rejects real values at or above 2⁶⁴, where conversion to an unsigned 64-bit integer is undefined in C++.
- **C05 — Operator file transactions.** Reject overlapping destinations before creating directories. Recheck each selected path, including its symlinks, and its recorded file identity before publication. Release original bytes as soon as an unchanged file has been parsed. If publication fails, attempt every rollback and preserve each error. Tests cover aliasing, both orders of nested paths, symlink replacement, changed inputs and a failed restoration. Replacement is atomic per file. Recovery across multiple files is best effort on a reported error. Writers order distinct directory locks by device and inode, and release held locks before waiting on a busy directory. This also permits older path-ordered writers to finish. There is no journal for a process or host failure between renames.
- **C06 — TOML list edits.** Remove surplus rows from the end so each deletion avoids shifting the remaining suffix. In 11 release samples shrinking 4,096 rows to one, the median fell from 8.16 ms to 92 µs for table arrays and from 8.14 ms to 73 µs for inline arrays. The measurement covers truncation only.
- **C07 — Logging.** Use the same channel update rules for startup, reload and explicit writes. Updating a name preserves its position and updates all matching rows. A restart test covers repeated CLI names and duplicate file rows in append and replace modes. Reject a sink path ending in `/.` before committing edits.
- **C08 — Secret argument cleanup.** Erase all operands of key options, including extra operands on a rejected command line. Preserve unrelated arguments. Tests use synthetic keys and check failed handoff, successful retry and single use of the keys and startup handle.

## Operator compatibility

All four shipped profiles match the native genesis bytes and validation outcomes. This includes the existing testnet Ficus alignment rejection.

An existing custom Rust store can have a different identity after this change if its genesis specifies a nonzero DAG gas estimate or if its PBFT lambda wraps the native block-time calculation. A corrected hash can cause the startup identity check to reject that store. A file chain ID above 2³²−1 or a zero derived block time fails selection before storage opens.

For an affected custom chain, preserve the original operator files and both stopped stores together. To run the corrected chain, use a matching primary and concrete backup pair or sync the verified genesis in a separate data directory. This review verified the identity calculation. It did not validate an in-place migration for a divergent custom chain.

## Consensus follow-up

**C09 — PBFT deadline after Cacti activation.** The Rust startup snapshot supplies four times the genesis lambda. The Rust PBFT manager uses the supplied deadline. The C++ reference uses the current round lambda and applies the fork's round-dependent propagation floor. The config parser checks the widths of the propagation bounds. The consensus review resolved C09 by carrying the propagation bounds into the live manager and checking both consumers across the fork and round boundaries. [Consensus review](rust_consensus_review.md#signed-vote-path-and-compatibility)

## Acceptance checks

| Contract | Observed result |
| --- | --- |
| Rust package and callers | All 44 config tests and the compile-fail doctest passed with all features. Standalone Clippy passed for all config targets and features with warnings denied. The all-features workspace tests passed. Cargo skipped the storage case that requires a separate mainnet snapshot. |
| Native selection | The C++ oracle reproduced canonical RLP, both genesis hashes and validation outcomes for mainnet, testnet, devnet and custom chain 7777. Additional probes covered gas coercion, the file chain ID limit and wrapped block time. The native devnet snapshot and the selected consensus and FinalChain caller tests passed. |
| Daemon startup and restart | Rebuilt the Rust-enabled daemon and offline test executable. The startup gate opened the qualified store. The files, services, wallets, restart, examples and packaging suites passed on both the baseline and final daemon. Selected fields matched across 116 public reports and 10 example observations. The qualified restart returned head 4 and recipient balance `0x10`. |
| Repository checks | The fast rewrite gate passed, including formatting, default workspace checks and bridge inventory checks. The staged whitespace and file-size checks passed on the full change using a temporary index. |
