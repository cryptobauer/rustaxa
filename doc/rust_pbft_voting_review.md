# rustaxa-pbft-voting review

The review covers all 13 files tracked at `24cc006d1`. The voting crate owns signed vote bytes, signature and VRF verification, sortition weights, and the validation decision. The consensus service supplies the prior period's stake and VRF key. Its admission runtime owns replay publication and the verified vote index. Keep those boundaries so a vote codec cannot read FinalChain or mutate replay state.

## Coverage

Paths are relative to `rust/crates/rustaxa-pbft-voting`.

| Baseline paths | Caller and disposition |
| --- | --- |
| `Cargo.toml`, `src/lib.rs` | P01. Retain the vote-kind byte contract used by the native query API. Test all 256 byte values. Select the dependency features needed by generation, inspection and RLP. |
| `src/generation.rs`, `src/generation/tests.rs` | P02. Local vote production sends a VRF request and then a signing digest to the selected wallet. Verify the proof and signer, then return the legacy vote bytes. Exercise direct and staged generation against C++ output. |
| `src/payload.rs` | P03. Admission needs weighted bytes for storage and unweighted bytes for slashing. Network egress needs a shared header and ordered proof/signature pairs. Retain the signed vote hash across those formats. |
| `src/validation.rs`, `src/validation/tests.rs`, `src/validation/tests/planning.rs` | P04, P08. The planner distinguishes a missing read from a completed read of zero. Preserve status, error precedence, threshold and replay instructions at each step. |
| `src/validation/canonical.rs`, `src/validation/wire.rs`, `src/validation/tests/canonical.rs` | P01, P04, P07. The service inspects the vote before reading stake or selecting a VRF key. Keep the signed and signing hashes distinct and preserve the existing decoding rules. |
| `src/validation/sortition.rs`, `src/validation/tests/sortition.rs` | P02, P05, P06. Proposer eligibility and vote validation share weight calculation. Use the native binomial weight for locally generated, received and replayed votes. Check the signed vote and CDF boundaries against independent reference results. |

## Findings and fixes

- **P01 — Identity and dependencies.** Share secp256k1 public-key recovery and Ethereum address derivation with the existing protocol crypto owner in `rustaxa-types`. Keep the original address-only API. The standalone voting package requests ECDSA, precomputed tables and standard-library support from k256. Its payload test uses a fixed reference address, which removes the direct test dependency on tiny-keccak.
- **P02 — Local signing.** Prepared requests bind the validated coordinates and identity to the message, proof or signing digest. Callers use read-only accessors between stages. Debug formatting omits secret key fields. The signed wire format and the wallet signing interface stay compatible. Rust source callers that directly constructed or mutated a prepared request must use the preparation functions.
- **P03 — Serialization.** Use the same encoder for signed gossip and weighted storage votes. Read sortition and signature fields as borrowed byte strings. Construct weighted and slashing payloads together during admission. Write optimized bundle entries directly to the output list in input order. The bundle encoders take records whose signatures admission or restore has already verified.
- **P04 — Staged validation and replay.** One inspection supplies the signer throughout stake and VRF-key lookup. A proof result belongs to that inspected vote, public key and strictness setting. Each call reevaluates the stake, threshold and replay decision. A failed strict VRF check now reports false in its evidence field. The consensus runtime still owns replay insertion. A malformed vote has no replay marker. A vote with a decoded but invalid signature can mark once. A future state result leaves the vote available for retry.
- **P05, P06 — Weight calculation corrected.** Rust converts the 256-bit hash with the reference’s 68-bit intermediate precision. It selects the first integer weight whose rounded binomial CDF reaches that value. The Rust port in `validation/binomial.rs` follows the integer-parameter branches of Boost.Math 1.87 and evaluates them with 64-bit significands to reproduce the Linux x86-64 reference. Cargo uses the same Rug/MPFR dependency as the VDF crate.

The signed cert vote at period 11, round 2, step 3 (hash `4d3150c7…`) has voter stake 2,000, total stake 2,000, and committee size 1,000. The old recurrence started with 0.5²⁰⁰⁰, which rounded to zero and yielded weight 2,000. The corrected Rust calculation and the C++ reference both return **997**. Generation and strict validation use the corrected rule at every period, including when recomputing historical votes. Operators coordinating nodes that used the previous Rust rule must account for potential quorum differences.

## Protocol decisions for separate review

**P07 — Accepted encodings and signatures.** The legacy C++ strict reader rejects trailing bytes after a complete outer vote. The Rust reader can treat a trailing byte as a fourth field. The native and Rust recovery paths also differ on high-s signatures. The normal signed vectors use low-s signatures. Preserve existing acceptance until the PBFT owner decides how to handle historical data and future ingress. [Related signature decision](rust_types_review.md#protocol-decisions-for-separate-review)

**P08 — Replay after a later lookup error.** The C++ vote manager inserts the marker after the first successful voter-stake lookup. If the key or total stake lookup later throws, the marker survives. The Rust service acts on the terminal decision and permits a retry on a future-state or unknown lookup error. Retain the Rust retry behavior. Any cross-client change needs an explicit PBFT replay policy.

## Acceptance checks

| Contract | Evidence |
| --- | --- |
| Signed vote interoperability | At reference revision `52dc668de`, eight native votes cover proposal, soft, cert and next steps, including 13, 255 and 256. Direct Rust generation and staged wallet signing matched native signing and vote hashes, proof and output, recovered identity, weight, gossip bytes and storage bytes. The signing and verification sources matched the upstream reference. Four focused native crypto tests passed. |
| Weight parity | Both gossip and stored encodings of the 2,000-stake certificate validate at weight 997. All 51 rounding regressions have expected weights from the legacy C++ linear scan. The Rust port passed a 10,151-row differential corpus against the x86-64 reference. This includes the original 181 comparisons, including equality at rounded CDF boundaries, zero and full probabilities, and hash extremes. |
| Bundle interoperability | Two cert votes from different signers matched the native optimized network bundle and the native weighted storage encoding in both orders. The native network decoder recovered the two vote hashes in order. The storage comparison exercised the serialization loop. |
| Admission and replay | The PBFT service and runtime tests exercised rejected signatures and proofs, retry, duplicate publication, FIFO eviction, zero-capacity replay, and rollback after a failed write. The packet ingress check rejects an invalid signature before admission. A wrong VRF key for a recoverable signer reaches the service and records rejection without publishing a weighted vote. |
| Validation cost | Before the Cargo-only numeric port, in a pinned release build, validating the same native cert vote with strict proof checking took a median of 888 µs at the baseline and 267 µs after the cleanup and weight correction. Sixteen alternating sample pairs measured 128 votes per sample. Both builds returned the same intermediate results and final weight of 15. The measurement includes decoding, signature recovery, VRF verification and weight calculation. It excludes FinalChain reads, locking, replay writes and serialization of the resulting payloads. |
| Rust checks | All 38 voting tests passed. Caller coverage includes 134 PBFT service tests and 33 vote runtime tests. The fast rewrite gate and all-features workspace tests passed. Cargo skipped the storage test that needs a separate mainnet snapshot. Clippy passed for all voting and types targets with warnings denied. The staged whitespace and file-size checks passed. |
| Native consensus gate | Fourteen of 15 native consensus tests passed. The markerless database rebuild test reported the same open and rebuild errors recorded in earlier reviews. The gate stopped there. The remaining RPC and network suites ran separately and passed all 51 and six tests respectively. The project defers production rebuild and retains this fixture. [Rebuild decision](../PLAN.md) |
