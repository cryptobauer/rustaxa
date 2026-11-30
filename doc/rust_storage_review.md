# Storage crate review

Reviewed all 94 files tracked under `rust/crates/rustaxa-storage` at `3b6b10f4e` (91 Rust files, one manifest, and two fixtures). Source locations below refer to that revision and are relative to the crate unless qualified. All 21 findings have an implementation or a verified compatibility decision. The review tables preserve the original findings. The [implementation record](#implementation-record) gives the changes and measurements.

## Contract and coverage

For one certified period, consensus maps the plan into a FinalChain batch. The batch carries the header, both hash indexes, receipts, supplied sidecars, and head number. The certified publication path persists a recovery intent, stages the concrete marker, commits concrete state, then commits the primary rows and deletes the intent. On reopen, recovery compares observed state with the prior and next states in the intent. Startup reads retained sidecars in numeric period order. Preserve those observations, including rejection of conflicting state. See `rustaxa-consensus/src/final_chain/{owner_publication,publication_commit,initialization}.rs` and `src/application_control/publication/concrete.rs`.

Each group includes the named module roots and all descendants, including unit tests.

| Reviewed group | Files | Consumer and result | Findings |
| --- | ---: | --- | --- |
| `src/{config,error,db}.rs`, `src/db/` | 8 | Node startup opens the database. Light-history cleanup removes related indexes. Predecessor reads pin a consistent snapshot. | S02–S04, S18 |
| `src/{application_control,coordination}.rs` and their directories, `src/concrete_state/{lifecycle,reader,mod,codec,snapshot}.rs`, lifecycle and reader directories, `tests/fixtures/` | 35 | Certified publication and reopen reconcile the store pair. Historical readers verify membership and absence. Retain guard ownership, generation checks, and independent fixture rows. | S03, S05–S07, S18 |
| `src/concrete_state/{writer,trie_writer,physical_node,witness_rlp}.rs` and their directories | 22 | Execution prepares observer phases. The writer preserves canonical roots and rollback. Retain sibling authentication, independent reference rows, and probe isolation. | S05, S08–S11 |
| `src/{dag,transaction,pbft,metadata,period,pillar}.rs` and their directories | 13 | Consensus restores votes and pillar state. Finalization publishes DAG levels and transaction locations. Metadata and period lookups retain missing-row semantics. | S01, S12–S16 |
| `src/final_chain.rs` and `src/final_chain/` | 4 | FinalChain publication commits block lookup rows together. Restart restores sparse snapshot history. Keep preparation separate from commit. | S15–S18 |
| `Cargo.toml`, `src/{main,lib,test_paths,integration_inspection}.rs`, `src/diagnostics/` | 12 | The diagnostic binary inspects an existing store. Execution tests consume the feature-gated integration image. Retain isolated test paths and feature gates. | S19–S21 |

## Correctness and recovery

Address durable data integrity and resource settings first. The storage crate owns these actions unless a second owner is named.

| ID and decision | Evidence and impact | Next action and acceptance check |
| --- | --- | --- |
| S01 · Fixed | `src/pbft/manager_round.rs` deleted a vote slot before its standalone replacement put. A failed put lost the last bundle. The batched production caller also queued an unnecessary deletion. | Both paths now overwrite the same key with the same vote bytes. The new failed-put test reads the previous bundle back. The existing batch test checks visibility before and after commit. Track the analogous C++ delete-before-insert at `libraries/core_libs/storage/src/storage.cpp`, method `replaceTwoTPlusOneVotes`. |
| S02 · Fix next | `src/config.rs` defines a 2 GiB database write-buffer budget. `src/db.rs` applies it through the per-column-family setter, then copies the options into each descriptor. The C++ opener sets a database-wide budget. | Apply the database-wide setting. Compare persisted RocksDB database and column-family options on create and reopen with a distinctive test budget. Actual memory use needs measurement. |
| S03 · Fix | The numeric comparator in `src/config.rs` assumes both keys are eight bytes. Recovered primary rows in `src/application_control/publication.rs` can reach raw storage without that guarantee. | Validate numeric-key widths at the boundary and preserve a total, panic-free comparator order compatible with existing stores. Cover recovery refusal, valid numeric ordering across 255/256, and reopen. Account for the internal column-ID probes. |
| S04 · Fix | `src/db/prune.rs::finalized_period_index_keys` uses RLP item counts to derive deletion keys. The locked RLP iterator can stop on an invalid child. Cleanup can derive an incomplete set and remove the source period. | Check complete traversal before committing deletions. Verify that a read error preserves the period and all reverse indexes after reopen. Keep supported four- and five-field rows. |
| S05 · Fix | `src/concrete_state/codec.rs::field_data` reads an RLP payload without checking the field kind. The descriptor root and physical account fields can accept representations the reference reader rejects. | Enforce the byte-string contract. Compare canonical and historical account rows with the reference and check malformed-data errors through the reader. |
| S06 · Defer format decision | `src/application_control/publication.rs::encode` on the certified intent stores both complete slot catalogs. Its decoder caps the entire intent at 32 MiB. Catalog growth alone can prevent another certified period from being published. | The publication owner should establish supported catalog sizes, then choose a compatible representation. Validate recovery of existing intents, an unchanged large catalog, one added slot, and each interruption point. Keep the recovery bound. |
| S08 · Defer API decision | `src/concrete_state/writer/content.rs::persist_contents` can stage versions before descriptor publication. After reopen, retry can collide with those persisted rows. The identified external caller is an EVM test. | Trace downstream fixture clients before narrowing the public staging API. Verify retry, visibility of unpublished data, and atomic lifecycle publication on reopen. |
| S17 · Defer compatibility decision | `src/final_chain/bloom.rs::decode_final_chain_log_bloom_chunk` documents strict decoding for present chunks but also accepts a present empty value as an all-zero chunk. The unit test covers a missing value and a wrong-sized entry. | Check reference reads and supported stores for the present-empty case. Make the agreed behavior explicit in the public contract and test both lookup and publication. |

## Cost and maintainability

| ID and decision | Evidence and impact | Next action and acceptance check |
| --- | --- | --- |
| S07 · Measure | A finalized point read takes a lifecycle observation and opens a pinned reader. `src/concrete_state/lifecycle/open.rs` validates and re-encodes the full slot catalog under the application guard. | At fixed query volume, vary catalog size. Measure allocations, latency, and writer wait before selecting what verified metadata the reader can reuse. Check concurrent reads and reopen. |
| S09 · Measure | `src/concrete_state/writer/preparation.rs` clones accumulated rows for each observer phase. `rustaxa-execution/src/period_kernel.rs` calls it for each transaction. With a constant number of new rows per phase, cumulative copied bytes grow quadratically. | Measure copied bytes across increasing transaction counts. Evaluate a phase-local delta merged only after validation. Compare exact reference rows, roots, and rollback after a failed phase. |
| S10 · Fix | `src/concrete_state/physical_node/{storage_inventory,touched_storage}.rs` repeat the authenticated storage trie walk. One also records visited hashes. The account inventory's root mismatch message identifies storage. | Share the storage walk and retain the distinct account commitment. Compare ordered entries, limits, visited hashes, and rejection behavior for checkpoint and retention callers. Correct the account diagnostic. |
| S11 · Measure | An account membership proof reads the selected physical version in `src/concrete_state/physical_node.rs`. The writer selects it again in `writer/content.rs` and on the value-read path. | Count seeks per member read. Evaluate returning the verified bytes. Preserve conflict checks for absent accounts, tombstones, corrupt rows, and the pinned view. |
| S12 · Measure | `src/pillar.rs::latest_rlp` path scans historical blocks for the largest period at bootstrap. RocksDB orders this column numerically. | Compare rows visited and startup time across history sizes. Define handling of invalid keys, iterator errors, and empty tip rows before using a reverse seek. Check 255/256 and reopen. |
| S13 · Fix | `src/pbft.rs` builds sorted vote records with all payloads for the hash-only own-vote and extra-reward-vote deletion paths. | Collect validated hashes and drop each payload as the iterator advances. Verify identical order, errors, and deleted keys. Measure peak live payload bytes. |
| S14 · Fix | `src/dag/{finalization,write}.rs` repeat the sorted level-index merge and encoding. | Share that operation under the DAG repository. Check repeated hashes within a level, existing rows, expiration, reported counts, and the outer batch. |
| S15 · Defer cross-crate change | `src/transaction.rs` has two writers for transaction locations. FinalChain also encodes the same location in its publication batch. Consensus has separate readers in transaction storage, DAG sync, and queries. A finalized query can read and decode the location twice. | Storage and consensus should share one location codec. Check legacy arity and system flags, pending precedence, missing payloads, exact persisted bytes, and point-read count. |
| S16 · Defer test consolidation | Repository test backends duplicate ordered maps, seeks, and batches. Bytewise ordering differs from numeric RocksDB columns and several mocks take a separate lock per batch operation. | Share a test backend only where its semantics match. Compare numeric seek and atomic batch visibility against RocksDB. Keep independent expected rows and fault injection. |
| S18 · Fix | `src/{db/prune,concrete_state/codec,final_chain}.rs` implement Keccak-256 already exported by `rustaxa-types`. Consensus also hashes system transaction payloads during publication. | Reuse the primitive, preserving each owner's preimage and validation. Compare known hashes, persisted keys, and existing Go/reference trie vectors before removing a direct dependency. |

## Diagnostic client

| ID and decision | Evidence and impact | Next action and acceptance check |
| --- | --- | --- |
| S19 · Fix | `src/main.rs` counts the outer fields of a compact DAG bundle. `src/diagnostics/producers.rs` also iterates those fields as blocks. Normal periods can report the wrong count and producers. | Use the existing typed bundle and canonical block reconstruction. Check one- and four-block periods and an absent reverse index through the CLI. |
| S20 · Fix | `src/main.rs` parses PBFT head hashes with unchecked assumptions and normalizes signature recovery IDs modulo four. Recovery diagnostics can also classify malformed index rows as absent. | Use checked head, signature, and index readers. Check a valid legacy head and ensure invalid data yields a diagnostic error without an attributed producer or a successful recovery report. |
| S21 · Defer until measured | `src/diagnostics/recovery.rs` scans DAG payloads twice and retains raw and decoded blocks. Anchor details depend on the first entry collected from a hash map. | Measure rows read and peak memory on the same store. Count levels during decoding and specify deterministic anchor selection or report all anchors. Compare output on a two-anchor fixture. |

## Implementation record

The fixes keep the storage crate boundary. The storage owner handles database options, key order, publication, and lookup bytes. Consensus consumes the stored transaction location and keeps ownership of protocol decisions.

| Findings | Change and compatibility evidence |
| --- | --- |
| S01–S04 | A single put replaces a saved vote bundle. A failed put preserves the prior bundle. Create and reopen checks inspect the database-wide write-buffer option and independent column settings. Numeric columns reject invalid key widths before database access. The comparator preserves numeric order for valid keys. Pruning checks the complete RLP before it deletes a period or its reverse indexes. |
| S05–S07 | Physical account and descriptor fields enforce their RLP types. New version 2 recovery intents use the catalog digests already committed in the prior and next provenance. The reader still checks version 1 intents and their complete catalogs. Tests publish periods with 310,000 and 310,001 slots and reopen interrupted store pairs. Point reads compare pinned catalog bytes with the already validated bytes. The comparison still reads the catalog. Recover a pending version 2 intent before downgrading to a version 1 reader. Rust clients of the intent now use the prior database identity and committed coordinate accessors in place of the old full-observation accessor. |
| S08–S11 | The synthetic EVM fixture writes its descriptor and rows in one synchronous batch. Its former public staging method is now test-only. Old partially staged fixtures reject retries and keep their rows for restoration from the fixture source. Execution merges validated phase rows, reuses authenticated account reads, and shares one storage trie walk between inventory and retention. |
| S12–S15 | Pillar bootstrap reads from the newest numeric key and stops at the first valid nonempty row. A read error encountered before that result propagates. PBFT hash collection releases each vote payload as it advances. DAG finalization shares the sorted level merge. Consensus and storage share the legacy transaction location codec. Queries reuse the finalized lookup while retaining pending precedence and the legacy three-field system flag rule. |
| S16–S18 | Seven repository test suites share a backend with numeric column ordering and atomic batches. Its seek, iteration, and batch behavior is checked against RocksDB. Missing and present-empty bloom rows both mean zero in the C++ reader. The Rust query and publication test exercises an empty row after reopen. Storage uses the shared Keccak primitive and keeps the preimages in their existing owners. |
| S19–S21 | The diagnostic CLI counts and reconstructs the actual blocks in each compact DAG bundle. It checks head JSON, signature recovery IDs, index rows, and recovered block hashes. It decodes nonfinalized DAG blocks in one scan. For competing proposals it selects the lowest anchor hash for the detailed report. |

### Measured results

The baseline is `3b6b10f4e`. Each row compares the same fixture and operation on both implementations. These are local measurements.

| Workload | Before | After |
| --- | ---: | ---: |
| Retained point read with 10,000 catalog slots, median of ten debug-profile samples | 70.36 ms and 8,101,604 bytes of Rust allocations | 0.866 ms and 619 bytes |
| Existing key and value bytes moved across 64 observer phases, one 512-byte code value added per phase | 1,096,704 | 0 |
| Version seeks for one member account read | 3 | 1 |
| Pillar bootstrap with 4,096 rows, median of 21 samples | 3.462 ms | 0.0152 ms |
| Peak live vote payload bytes while collecting 512 hashes from 8,191-byte vote records | 4,193,792 | 8,191 |
| RocksDB memtable lookups for the measured finalized system transaction query | 3 | 2 |
| Diagnostic CLI on 8,194 nonfinalized DAG rows, rows visited and median peak RSS over three runs | 16,388 visits and 184,896 KiB | 8,194 visits and 117,816 KiB |

The baseline coverage map is in `/home/devbox/artifacts/rustaxa-cleanup/storage-crate-review-3b6b10f4e/`. The comparison harnesses, logs, and exit statuses for the fixes are under `/home/devbox/artifacts/rustaxa-cleanup/storage-fixes/`.

### Integration checks

The default workspace gate passed 2,371 Rust tests. The locked all-feature run passed 2,378. Both runs skipped the test that requires an independent mainnet snapshot. All four native storage tests passed. The rebuilt storage conformance runner matched all 52 values from the retained C++ reference runner.

The offline App exercised interrupted certified publication, historical RPC, and restart. The rebuilt daemon also served block 4 with hash `0x92c453b40c95026d5650af4b59df94201cc953189c9533b463a3e54a86e2eb99` and recipient balance `0x10` before and after restart on a copy of the earlier qualified store. The native build now declares GMP and MPFR on the imported Rust archives so the linker resolves bundled GMP objects in the required order.

Of 33 registered CTests, 31 passed on the first run. The Go suite passed on retry with the clean RocksDB link options and `libm`. The remaining native failure was the documented markerless database rebuild case. It reported `PRODUCTION_REQUIRED_STATUS_MISSING` on open and `PRODUCTION_EXISTING_STATE_REQUIRED` for rebuild.

After rebase onto `e0023cf83`, the rebuilt daemon initialized empty stores from genesis and returned the same block hash and account balance after restart. Both Python cluster tests advanced past fresh startup. The recovery test reached explicit rebuild, which returned `PRODUCTION_EXISTING_STATE_REQUIRED`. The Ethereum JSON-RPC test reached contract simulation and returned `HistoryUnavailable` at finalized period 4. The earlier workspace and native suite counts above apply to the pre-rebase checkout.
