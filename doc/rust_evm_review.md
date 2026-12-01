# rustaxa-evm review

The review covers all 114 files tracked at `94ccbc88a`, including 105 Rust files, the manifest and eight fixture files. The EVM crate owns frame execution and transaction settlement. The execution crate owns period processing and durable publication. Keep those responsibilities in their current crates. The shared calldata gas calculation belongs in `rustaxa-types`, which both pool validation and the EVM already use.

## Coverage

Paths are relative to `rust/crates/rustaxa-evm`. Each baseline path appears once.

### Package and execution contracts

E01, E02. The manifest limits the test signing dependency to ECDSA, precomputed tables and standard-library support. The driver and the execution crate consume the native port, ordered input mutations and full-width amounts. Mixed genesis fixtures also serve the period executor.

- `Cargo.toml`.
- In `src`, `contracts.rs`, `lib.rs`, `native.rs`.
- In `src/contracts`, `amounts.rs`, `native_invocation.rs`, `native_journal.rs`, `native_port.rs`, `tests.rs`.
- In `tests`, `contracts.rs`, `native_adapter.rs`, `native_driver_reference.rs`, `slashing_hard_error.rs`.
- In `tests/corrected_rules`, `slashing_stage.rs`.
- In `tests/native_adapter`, `duration_observations.rs`, `lifecycle_receipts.rs`.
- In `tests/native_driver_reference`, `consensus_frames.rs`, `input_aliases.rs`, `owner_registry.rs`, `stateless_frames.rs`.
- In `tests/slashing_hard_error`, `concrete_abort.rs`, `nested_calls.rs`, `stage_binding.rs`.
- In `tests/support`, `mixed_genesis.rs`, `mixed_native.rs`, `system_execution.rs`.
- In `tests/support/mixed_genesis`, `concrete_rows.rs`.
- In `tests/support/mixed_native`, `projection.rs`, `recording_read.rs`, `tests.rs`.

### Replay and trace output

E03. RPC replay binds the preceding state and returns ordered structured or OpenEthereum output.

- In `src/driver`, `frame_trace.rs`, `opcode_trace.rs`, `openethereum.rs`.
- In `src`, `openethereum_trace.rs`, `structured_trace.rs`, `trace.rs`, `trace_runner.rs`.
- In `src/trace_runner`, `native_replay.rs`.
- In `tests/fixtures`, `trace_public.json`.
- In `tests`, `trace_driver_reference.rs`, `trace_runner_reference.rs`, `trace_structured_reference.rs`.

### Frame execution

E01, E04. Check CALL and CREATE entry, child checkpoint ownership, interpreter memory and the result returned to the parent.

- In `src`, `borrowed_memory.rs`, `driver.rs`, `frame.rs`, `host.rs`, `input.rs`, `revert.rs`.
- In `src/driver`, `call_frame.rs`, `create_frame.rs`, `entrypoints.rs`, `frame_result.rs`, `interpreter.rs`, `root_frame.rs`, `stateless_dispatch.rs`.
- In `tests/corrected_rules`, `return_data_copy.rs`.
- In `tests`, `frame_reference.rs`, `host_driver_reference.rs`, `mcopy_reference.rs`, `nested_frame_reference.rs`.
- In `tests/host_driver_reference`, `call_preentry.rs`, `host_state.rs`.

### Journal

E05. The period executor consumes settled writes. Nested frame reverts restore the parent view before it can settle.

- In `src`, `committed_reader.rs`, `journal.rs`.
- In `src/journal`, `account.rs`, `checkpoint.rs`, `duration.rs`, `lifecycle.rs`, `native_duration.rs`, `native_state.rs`, `settlement.rs`, `storage.rs`.
- In `tests/corrected_rules`, `journal_undo.rs`, `selfdestruct_refund.rs`, `transient_storage.rs`.
- In `tests/fixtures`, `journal_local.json`.
- In `tests`, `journal_reference.rs`, `selfdestruct_reference.rs`, `wide_storage_reference.rs`.

### Stateless precompiles

E06. Dispatch returns gas, canonical result bytes and the historical or corrected error class.

- In `src`, `bls.rs`, `curve_precompiles.rs`, `falcon.rs`, `modexp.rs`, `p256.rs`, `stateless.rs`.
- In `src/bls`, `primitives.rs`.
- In `tests`, `bls_reference.rs`, `curve_precompiles_reference.rs`, `falcon_reference.rs`, `modexp_reference.rs`, `p256_reference.rs`, `stateless_reference.rs`.
- In `tests/corrected_rules`, `falcon.rs`.
- In `tests/fixtures/bls`, `public.json`.
- In `tests/fixtures`, `curve_precompiles_reference_public.json`.
- In `tests/fixtures/falcon`, `local.json`, `public.json`.
- In `tests/fixtures/p256`, `public.json`.

### Admission, profiles and simulation

E07, E08. Pool admission and execution share checked intrinsic gas arithmetic. Simulation binds a disposable journal to one reader and correction stage. Retain opcode activation, gas constants and the estimate search termination rules.

- In `src`, `envelope.rs`, `estimate.rs`, `profile.rs`, `simulation.rs`.
- In `src/simulation`, `corrected.rs`.
- In `tests`, `corrected_rules.rs`, `corrected_simulation.rs`, `envelope_reference.rs`, `estimate_reference.rs`, `profile_reference.rs`, `simulation_reference.rs`.
- In `tests/corrected_rules`, `profile_admission.rs`.
- In `tests/corrected_simulation`, `native_simulation.rs`.
- In `tests/fixtures`, `api_public.json`.
- In `tests/support`, `api_fixture.rs`, `profile_host.rs`.

## Findings and decisions

| ID | Decision and evidence |
| --- | --- |
| E01 | Use one four-limb projection for balances, gas price, call value and block difficulty. Keep full-width signed arithmetic until the persistence or EVM word boundary. Projecting a 4,096-byte value used to allocate 4,096 bytes. The focused allocator check recorded zero after the change. |
| E02 | Validate ordered native input changes against borrowed bytes. A copy is necessary only when a later change must see an earlier change. Share conversion of fixture aliases and mutations between simulation and period ports. |
| E03 | Match the pinned Go OpenEthereum tracer for a root contract whose first opcode is STOP. Its VM opcode list is empty. Match Go’s unsigned quadratic memory-cost calculation for failed opcode trace quotes. Build structured storage output once per serialization. Enable exact JSON number parsing for tests so replay uses the supplied full-width nonces. |
| E04 | Roll back a failed nested native CALL before unwinding its parent. Replay now preserves the missing code address and hash. Defer calldata copies until frame admission and transfer owned return buffers where possible. |
| E05 | Use the loaded account's storage root for a cold slot read. Keep the previous slot value for undo and preserve the original value for gas accounting. Borrow cached account metadata without copying staged code. Encode per-opcode diagnostics, slot values, account reads and log payloads only during capture. A cold slot read took one account read, down from two. All 30 recorded diagnostic events matched the baseline. Both pinned Go exporters reproduced the ten-case journal fixture byte for byte. |
| E06 | Remove repeated curve operations on successful BLS pairing and internal scalar arithmetic. Preserve Go's error order on failed batches. Borrow complete modular exponentiation operands and reuse precompile buffers. The 210-row BLS test took a median 0.780 seconds after the change and 1.152 seconds before it across three debug runs per version. Check all 309 retained BLS, curve, P-256 and Falcon reference rows, including outputs, gas and errors. |
| E07 | Share the checked calldata gas calculation with transaction validation. Preserve configurable prices, signed balances, Cornus nonce handling and insufficient-transfer charges. Exercise overflow, zero price, negative balances and fees wider than an EVM word. |
| E08 | Share simulation period validation, journal construction and nonce substitution. Corrected queries use the identity checked at entry. Gas estimation reuses its private request across probes. Each probe still creates a fresh journal and native session. |

## Revert through the production caller

A signed period-one transaction called a parent that reverted after its child executed SELFDESTRUCT. A synthetic signed candidate exercised the same transaction stream used by certified publication. The probe used an unpublished checkpoint. The Rust period kernel and pinned Go state transition agreed on each of the eight transactions through that revert, including intermediate roots, cumulative gas, status, logs and output. The revert used 51,732 gas, advanced the sender nonce from 7 to 8 and left the child code and balance of 7 in place. The beneficiary stayed absent. Both implementations produced root `b7ddb78c3a69868eb1af3fff1ce4748555960f8a3dee923a8ed9c2293122c785`.

A separate ordinary CALL regression checks nonempty return data. It transfers 17, clears a slot initially set to 7, emits a log and reverts with byte `ab`. The sender pays 26,413 gas and advances its nonce. Settlement restores the slot, drops the transfer and log, and applies zero refund. For RPC replay, the Go dry runner and Rust matched on 21,054 gas and all 100 ABI revert bytes. All 28 successful Go replay responses matched by JSON value. The Go reference panicked in the mode with both trace flags disabled. The structured trace regression also checks the digest of all 5,305 Go output bytes.

## Follow-up

- **E09 — Frames-only OpenEthereum traces.** The interpreter captures stack and memory before each opcode even when the caller requests only frame results. The observer uses stack information to render faults and jumps. Measure copies on a representative call-only replay before changing the observer interface. Keep the frame output and error text as the acceptance check.
- **E10 — StateAPI error text.** For the signed revert, the EVM returns the expected typed failure. At the reviewed revision, the execution publication adapter formatted that failure as `Revert`. The pinned Go StateAPI RLP contains `execution reverted`. The external receipt status, gas and state root match. The projection digest enters stored provenance and recovery checks. The subsequent execution review verified replay and interrupted publication, and adopted the Go spelling for every period. [Resolution](rust_execution_review.md#x06-stateapi-publication-and-recovery)

## Verification

- The all-feature EVM package tests, strict package Clippy and full all-feature workspace tests passed. The fast workspace gate passed formatting, default-feature tests, Clippy and both architecture guards. The staged whitespace and file-size checks passed with the patch in a temporary index.
- The native storage suite passed four tests. State API passed three enabled tests, RPC passed 51 tests, and the daemon version and offline startup-head checks passed. The native consensus suite passed 14 of 15. Its markerless-history test reported `PRODUCTION_REQUIRED_STATUS_MISSING` at open and `PRODUCTION_EXISTING_STATE_REQUIRED` at rebuild, as recorded in the [rebuild decision](../PLAN.md).
