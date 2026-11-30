# rustaxa-vdf review

The review covers all 19 files tracked at `2934e9830`. The DAG proposer supplies a verified VRF proof, message, difficulty, and lambda to the VDF worker. The worker returns a four-field RLP payload. DAG admission derives the messages from the block, verifies the embedded VRF proof, checks the difficulty, and verifies the Wesolowski proof. The standalone verification API also supports callers that already have a verified VRF output.

## Coverage

Paths are relative to `rust/crates/rustaxa-vdf`.

| Paths | Contract and disposition |
| --- | --- |
| `Cargo.toml`, `src/lib.rs` | V01. Keep the crate as the common proof owner for DAG, PBFT voting, and wallet configuration. Its public modules support independent Rust clients. |
| `src/config.rs`, `src/sortition.rs`, `src/vdf_sortition.rs` | V02. Check configuration defaults, vote normalization, bucket arithmetic, RLP field order, and status reporting at the DAG caller. |
| `src/hash.rs`, `src/puzzle.rs` | V03. Preserve challenge selection, big-endian input reduction, and the iteration count. The low-level puzzle constructor requires a nonzero modulus. |
| `src/prover.rs`, `src/vdf.rs`, `src/verifier.rs` | V04. Check both proof phases, cancellation, challenge construction, verification, and integer import limits. Keep the public owned and internal borrowed puzzle constructors. |
| `src/vrf.rs`, `build.rs` | V05. Check native library selection and rebuilds, fixed buffer sizes, pointer lifetimes, secret handling, error returns, and process-wide initialization. |
| `tests/basic_integration.rs`, `tests/boundary_tests.rs`, `tests/integration_tests.rs`, `tests/property_tests.rs` | V06. Check independent proof bytes, arithmetic, concurrency, malformed proofs, and randomized input coverage. |
| `benches/hash_to_prime.rs`, `benches/puzzle_operations.rs`, `benches/vdf_operations.rs` | V06. Time challenge search, puzzle creation, proving, and verification separately. |

## Findings and fixes

- **V01 — Build dependencies.** Select the integer, float, random, and standard-library support used from Rug. This removes the native MPC dependency for complex arithmetic. Fixed puzzle test inputs also remove the need for direct `rand` and `rand_chacha` dev-dependencies.
- **V02 — Repeated decoding.** The DAG admission and proposer paths decoded proof fields for inspection and decoded them again for verification. The admission service now decodes the block and its payload once each, down from three decodes of each. It retains the request fingerprint check and avoids hashing the block again for manager facts. The proposer also passes its decoded payload to verification. Keep the raw-byte status API for other callers. Compute difficulty in a wider integer and narrow once, matching the C++ return value even when the last bucket crosses 65,535. An explicit all-zero modulus now returns an error at the standalone verification boundary.
- **V03 — Challenge bounds and GMP draws.** Replace the unbounded process-wide table with one cached bound for the most recently used lambda. Compute misses outside the lock. Reuse the candidate integer and draw the sign bit directly. Repeated work at one chain setting uses the cached bound. Alternating settings can require recomputation. All ten challenge primes in the native comparison matched. In five release samples of 200,000 repeated constructions each, median time per construction fell from 41 to 17 ns at lambda 64 and from 92 to 18 ns at lambda 1500. These figures measure construction with a warm cache.
- **V04 — Proof work and cancellation.** Check cancellation at chunk and phase boundaries. Use a native counter inside each chunk and keep challenge failure distinct from observed cancellation in the worker. Signal all outstanding jobs before joining them at shutdown. The verifier checks excess input bytes before importing a residue into GMP, preserving accepted zero padding and limiting each import to the modulus width.
- **V05 — Native VRF linkage and buffers.** Cargo now tracks the selected sodium archive, so replacing it at the same path triggers relinking. The verifier borrows fixed-size keys and proofs for the synchronous native call. Tests check the public key, proof, and output against the vendored VRF vector.
- **V06 — Tests and benchmarks.** Replace duplicated round trips and assertions that accepted unexpected errors with independent C++ proof bytes, direct modular exponentiation, and per-seed concurrency checks. Criterion separates fixture setup from the measured operation and covers both proving and verification.

## Compatibility decisions

The cleanup retains the existing Rust rules in the following cases. Changes to them require a decision from the named protocol owner.

| Case | Observed difference and next decision |
| --- | --- |
| Proof range | The native verifier accepts some proofs greater than or equal to the modulus when the modular equation holds. Rust rejects those representations. DAG consensus owns admission and replay policy. |
| Lambda 1 | The C++ candidate range yields no prime and exhausts the search. Rust's minimum candidate bound can yield 5 or 7. DAG configuration and consensus owners must decide whether this setting is supported. |
| Non-strict VRF proof hashing | Rust propagates the native decode failure. The C++ non-strict wrapper discards its return code. PBFT owns the use of this compatibility path for vote validation and leader credentials. DAG uses strict verification. |
| Sortition RLP framing | Rust's decoder accepts trailing input and reads the VRF field through a payload accessor that also accepts lists. The corresponding strict C++ reader rejects trailing data and requires a byte string for the fixed-size field. DAG consensus owns any change to accepted historical or peer encodings. |

Native proof comparisons cover practical chain difficulties. At difficulty 63 the C++ prover's doubled 64-bit loop bound wraps to zero. Rust represents the exact iteration count. The large-count Rust tests exercise cancellation, without running a full proof at this difficulty.

## Acceptance checks

| Contract | Evidence |
| --- | --- |
| DAG proof generation and verification | The baseline Rust implementation, the reviewed implementation, and the native C++ reference produced the same two 604-byte payloads. The fixtures selected non-stale difficulty 8 and stale difficulty 11 at threshold 17. The public key, VRF proof and output, VDF proof and output, and full RLP matched. Full verification rejected a changed VRF or VDF message. Standalone VDF verification rejected a changed VDF message. |
| Challenge and residue arithmetic | Ten challenge vectors matched C++. A sweep of 4,745 lambda values found the candidate bounds agreed except at lambda 1. Rust tests check padded residues, rejection at the modulus, independently altered proof fields, and direct modular exponentiation. |
| Job lifecycle | Tests cover cancellation before work, within a large chunk, and at the end of the last partial chunk. Executor tests check completion, cancellation, consumption of a job ID, and worker errors. |
| VRF and native linkage | Rust reproduced the fixed seed, public key, proof, and output from the vendored VRF suite. An archive-replacement test kept the same library path and observed the new implementation after the rebuild. |

The fast rewrite gate passed. The all-features workspace run passed 2,354 tests. Cargo skipped one storage test that requires a separately supplied mainnet snapshot. All 48 VDF package tests, 41 Criterion smoke cases, and nine focused native crypto tests passed. Clippy passed on every VDF target with warnings treated as errors. The Rust-enabled release daemon built and returned its version.

The independent comparisons, measurement commands, exit statuses, review, and patch are in `/home/devbox/artifacts/rustaxa-cleanup/vdf-review-2934e9830/`.
