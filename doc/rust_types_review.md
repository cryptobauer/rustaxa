# rustaxa-types review

The review covers the 50 tracked files at `65035efec`. The crate owns shared protocol values, their byte representations, and the native bytecode installed at hardforks. Consensus, storage, execution, and bridge clients consume these values. The crate has no workspace dependencies, build script, unsafe Rust, or native handles. Its six direct dependencies each have production callers.

## Coverage

Paths in the table start in `rust/crates/rustaxa-types`. A directory includes all its tracked descendants and tests.

| Files | Consumer and result | Disposition |
| --- | --- | --- |
| `Cargo.toml`, `src/lib.rs`, `src/codec/mod.rs`, `src/codec/rlp/mod.rs` | Domain crates import the shared values and codecs. Typed decoders need a consistent way to check the length of an RLP item and its immediate children. | T01. Retain the crate boundary. Select ECDSA and precomputed tables for recovery. The crate has no Schnorr or PKCS#8 caller. |
| `src/transaction.rs`, `src/transaction/`, `src/crypto.rs` | Transaction admission consumes the sender, transaction hash, and chain ID. System records use a separate decoding path. | T02, T03, T09, T10 |
| `src/dag.rs`, `src/pbft.rs`, `src/codec/rlp/{dag,pbft,period}.rs` | The DAG proposer signs the unsigned digest and returns the canonical signed bytes. Finalized reads reconstruct a selected DAG block. PBFT reads link and proposer metadata. Period assembly preserves supplied signed items in order. | T01, T04. Retain the raw period assembler and its empty-data sentinel. |
| `src/pillar.rs`, `src/pillar/` | Pillar queries return stored blocks and votes. The signed vote and block hashes depend on the Solidity field order. | T01, T05, T11 |
| `src/final_chain.rs`, `src/final_chain/`, `src/codec/rlp/{final_chain,genesis}.rs` | FinalChain constructs and reads stored headers. Configuration derives genesis hashes. EVM callers convert account values at a fixed-width boundary. | T01, T06 |
| `src/concrete_lifecycle.rs`, `src/concrete_state.rs`, `src/concrete_state/`, `src/codec/rlp/concrete_lifecycle.rs` | Storage checks catalog and provenance hashes when opening or committing a concrete state. Execution receives typed account and slot changes. | T01, T07 |
| `src/native_code.rs`, `assets/native-code/` (16 binary files and their source record) | FinalChain and execution install the selected code at the designated account and period. | T08 |
| `src/evm_correction.rs` | EVM execution selects explicit rule sets. Existing constructors use the historical stage. | Retain explicit matches. Adding a stage requires choosing each applicable rule. |

## Findings and decisions

- **T01 — Exact RLP framing.** The RLP iterator can stop at a malformed child, and the raw payload accessor also accepts lists. Use shared framing checks for typed lists. Field decoders still own nested shapes and distinguish byte strings from lists. Keep projection and raw-byte APIs scoped to their documented fields.
- **T02 — Transaction fields and signing.** Require one complete nine-field signed record. Decode calldata, nonempty receivers, and signature scalars as byte strings. Preserve the optional empty receiver and legacy padded signature scalars. Check chain-ID and parity boundaries. A signed EIP-155 vector fixes the expected sender and hash. The public submission test also checks its first and duplicate reports against a hash from the C++ transaction implementation.
- **T03 — Public admission.** The native ingress recovered the sender for the account lookup and then decoded the same envelope again for queue admission. Move the received byte buffer into the decoded envelope and carry it through the head, account, and queue checks. Reject an account nonce wider than 256 bits before queue mutation.
- **T04 — DAG and PBFT.** Read the fixed-width transaction hash table directly when resolving compact DAG indexes. Bulk reads check the table once per bundle and retain block and transaction order. An indexed read starts reconstruction at the selected position. In a 4,096-block bundle, reading either endpoint made three allocation calls. Traversing the bulk iterator to the last position made 12,288. Move the proposer’s owned vectors into the block, recover from the checked digest, and use the shared signed-block encoder. The PBFT decoder borrows the signature and recognizes the two signed layouts. Use the period codec to assemble certified finalization bytes, including the optional Pillar bundle.
- **T05 — Pillar records.** The query built a temporary block-and-votes record and immediately decoded it. Decode the two borrowed fields directly. Preserve the distinction between a missing votes field, an empty bundle, and a present bundle with zero signatures. Reject an incomplete field. Stream validator deltas into the parent encoder in their original order. Retain the raw record API for clients that need the original bytes.
- **T06 — FinalChain headers and account values.** Use one field mapping for stored header reconstruction. Require the seven stored fields and a byte-string bloom of the specified width. Keep arbitrary-width account nonce semantics while avoiding intermediate big integers for increment, scalar comparison, and EVM conversion. Retain sorted genesis account encoding and the original balance snapshot representation.
- **T07 — Concrete lifecycle.** Validate catalog ordering, uniqueness, field widths, and canonical RLP before hashing the stored bytes. Hash the existing encoding during creation, preparation, and commit as well. In a 10,000-slot decode-and-hash test with 550,004 encoded bytes, total allocation and reallocation requests fell from 6,997,016 to 1,703,728 bytes. Both runs returned the same slots and catalog hash. The measurement covers allocator traffic for this operation.
- **T08 — Native code address and bytecode pairs.** The old tests checked each named byte array independently of the account that received it. Place each asset beside its address in the selector and check all 16 ordered address, length, and Keccak triples through `code_updates`. Both Go revisions in the [asset source record](../rust/crates/rustaxa-types/assets/native-code/README.md) supplied identical reference values. Two accounts intentionally receive identical bytecode.

## Protocol decisions for separate review

- **T09 — Signature recovery.** The C++ transaction implementation recovers the same sender for the low-s EIP-155 vector and its high-s counterpart. The Rust path returns a missing sender for the high-s form. DAG and PBFT also call the shared recovery function. Preserve the current Rust rule pending a protocol decision on admission and replay.
- **T10 — Empty transaction receiver.** C++ and Rust both decode an RLP empty list as contract creation. C++ signs the normalized empty string, while Rust hashes the received field. A C++ probe and a Rust probe returned the same transaction hash and different senders for the same record. Preserve the current signing preimage pending a decision on historical sender identity.
- **T11 — Compact Pillar signatures.** For an even recovery ID with bit 255 of `s` already set, C++ retains that bit and Rust clears it. Normalized low-s votes agree. Changing the high-s case would affect the signed vote hash and RPC output for such stored votes. Preserve current formatting pending the signature policy decision.

## Acceptance checks

| Contract | Evidence |
| --- | --- |
| Transaction identity and admission | Signed transaction vectors matched the C++ sender and hash for canonical input. Admission tests cover duplicate reports, head changes, and rejection before queue mutation after reopening a store with a 33-byte account nonce. |
| Finalized DAG and PBFT bytes | Certified publication and sync reproduced the C++ two-block period fixture byte for byte. Indexed reads and bulk traversal have tests for reordered and repeated transaction indexes and malformed selected records. |
| Pillar queries | The bridge reproduced the C++ RPC fixture with and without signatures. Storage-backed query tests distinguish a missing votes field from a malformed field. |
| FinalChain and genesis | A C++ probe reproduced the Ethereum header hash and rejected extra fields and trailing bytes. Four network configuration tests passed. Rust requires a byte-string bloom. The permissive C++ hash conversion can produce zero for a malformed bloom. |
| Concrete state | Go StateAPI vectors matched the marker, provenance, and catalog encodings. Old and new catalog decoders agreed on 44,204 inputs. Storage bridge tests passed and the Rust and C++ conformance transcripts matched. |
| Runtime | The release daemon started from genesis and reopened the retained block-4 store. The HTTP client observed the same head and recipient balance (`0x10`) after restart. |
| Native consensus suite | Fourteen of 15 tests passed. The markerless rebuild fixture returned `PRODUCTION_REQUIRED_STATUS_MISSING` at open and `PRODUCTION_EXISTING_STATE_REQUIRED` at rebuild, as recorded in the [storage review](rust_storage_review.md). |

The fast rewrite gate passed. The all-features workspace run passed 2,396 tests, including all 82 types tests. Cargo skipped the storage test that requires a separately supplied mainnet snapshot. Standalone Clippy passed for all types targets with warnings treated as errors. The staged whitespace and file-size checks passed against a temporary index.

The test logs, exit statuses, independent probes, allocator harnesses, and patch are in `/home/devbox/artifacts/rustaxa-cleanup/types-review-65035efec/`.
