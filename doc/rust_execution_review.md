# rustaxa-execution review

The review covers all 27 files tracked at `7a86186d7`, including 25 Rust files, one manifest and one JSON fixture. The execution crate binds consensus decisions to an EVM session and a concrete state owner. Keep the certified publication authority in consensus and the paired-store recovery protocol in storage. Detached probes can compute the same transaction stream without acquiring either write capability.

## Coverage

Paths are relative to `rust/crates/rustaxa-execution`. Directory entries include every baseline file below that directory.

| Paths | Consumer, contract and disposition |
| --- | --- |
| `Cargo.toml`, `src/lib.rs` | Native clients open the production application. Retain the integration feature gate and public exports. Limit the fixture signing dependency to ECDSA, precomputed tables and standard library support. |
| `src/period_kernel.rs`, `src/fixtures.rs`, `src/fixtures/`, `tests/fixtures/` | X01. The production period and the detached proposal probe share ordered execution. Keep hard errors distinct from completed EVM failures. Check intermediate roots, account writes, fee credits and the next transaction. Verify the retained fixture inputs against their source. |
| `src/native.rs`, `src/native/` | X02. A native invocation must use the stage and reads that established its gas quote. Preserve the order and expected values of raw writes. Distinguish absent, tombstoned and present empty rows. Keep the prepared pending and disposable simulation lifetimes distinct. |
| `src/production_dag_gas.rs` | X03. The DAG gas client and RPC simulate against an authenticated state. Preserve signed transaction order, direct DPoS routing, historical header selection and one fresh journal and native session per EVM transaction. |
| `src/production_transition.rs`, `src/production_transition/prepared.rs` | X04, X06. Certified execution supplies concrete effects, a projection digest, native receipts and ordinary receipts to the publication owner. Check ordered bytes and checked cumulative gas through the consumer. |
| `src/production_owner.rs`, `src/production_owner/` | X05, X06. Check scheduler, network and query capabilities, VRF identity, certified submission, publication and reopen. Preserve rejection of a stale certificate or foreign store. |
| `src/result_codec.rs`, `src/result_codec/tests.rs` | X07. The proposal result digest binds ordered transaction identity, status, output, refund, logs, position and intermediate root. Retain the version-one digest vectors. |

## Changes

- **X01. Period execution.** Share the existing native code update type, block hash adapter, classifier and historical profile with the probe. Copy code at the point the concrete store needs ownership. Share the fixture loaders between the fee and ordered execution tests. Keep the policy digest fixture independent and compare both encoders with a Go RLP and Keccak vector.
- **X02. Native adapter.** Move owned native return data, log data, mutation values and failure strings into the EVM outcome. Revalidate recorded reads by reference. A changed account or raw slot still invalidates the quote. Keep the native session inline to avoid a heap allocation for each probe.
- **X03. DAG gas and finalized calls.** Read and decode one finalized header for a batch of EVM estimates. The first EVM transaction selects it after signature and hash validation. Empty and direct-DPoS-only batches skip that read. Each simulated transaction checks its checkpoint identity and receives its own execution state. Use the independently verified four-byte Solidity selectors for the pillar queries. A repeated three-transfer estimate in the owner fixture checks order, gas and store isolation.
- **X04. Projection and receipt construction.** Read the final touched accounts once for both outputs. Move the effect list into the projection. Build external receipts when cumulative gas is available. Share the StateAPI transaction field encoder with consensus while preserving its seven-field RLP layout. Check the signed parent revert against exact transaction and receipt bytes.
- **X05. Store identity and owner handles.** Use one genesis fingerprint derivation across bootstrap, FinalChain, reopen and fixtures. A Go Keccak vector pins the existing domain and byte order. The shared application handle now owns the bound application directly. Extend reopen coverage to historical recipient balances and ordered receipt lookups.
- **X07. Proposal digest.** Borrow native error text and the invalid-opcode byte during RLP encoding. Preserve the existing status tags, byte widths and version-one digest.

## X06. StateAPI publication and recovery

Rust publishes a top-level revert as `execution reverted` for every period, matching the Go EVM used by existing C++ nodes. The project has no deployed Rust nodes that require the earlier spelling. The StateAPI result contributes to the publication digest. C++ derives the receipt status from whether the code and consensus errors are empty. The signed replay matched Go for all eight StateAPI results, ordinary receipts, outputs, logs, gas values and intermediate roots. The parent revert used 51,732 gas and brought cumulative gas to 436,176.

A compatibility harness ran a signed reverting CREATE through the production Rust owner at gas 53,218. It switched the writer spelling before opening the stores again. The normal publication and all four injected interruption points reached period two. The harness compared logical rows across 37 primary columns and nine concrete columns.

| Interruption | Result on reopening |
| --- | --- |
| After the primary intent or after the concrete marker | Recovery returned to period zero. Retrying with the Go spelling encoded a different result for the same revert and produced the same concrete state root. |
| After the concrete commit | Recovery completed the recorded primary writes. The historical publication retained its original provenance. |
| After the primary batch, or after normal completion | Reopen retained period one and allowed the successor to publish. |

The harness modeled interruptions by closing and reopening both stores within one process.

## Checks

The fast workspace gate, all 2,394 all-feature workspace tests, strict execution-crate Clippy, and both staged patch checks passed.

The native adapter tests cover raw storage classifications across prepare and invoke. The shared digest tests pin the genesis fingerprint and the version-one system policy with independent Go vectors. The signed parent-revert regression pins transaction, Go StateAPI result and ordinary receipt bytes. The offline App passed all 11 owner scenarios, startup and lifecycle checks. The native storage suite passed four tests, State API passed its three enabled tests, and RPC passed 51 tests. The native consensus suite passed 14 of 15. Its markerless-history rebuild fixture reproduced `PRODUCTION_REQUIRED_STATUS_MISSING` at open and `PRODUCTION_EXISTING_STATE_REQUIRED` at rebuild. [Existing rebuild decision](../PLAN.md)

The review identified redundant reads, copies and encodings and checked outputs through the callers. It did not measure end-to-end throughput.
