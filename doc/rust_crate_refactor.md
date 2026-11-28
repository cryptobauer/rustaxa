# Rust crate contracts and refactoring milestones

Baseline `fb47bcde8` contains eight workspace crates. Preserve canonical encodings, historical database reads, consensus results, current-height RPC, and native bridge signatures. Migrate workspace Rust callers together when an API changes. Check tests, feature builds, native consumers, benches and replay tools before narrowing an interface. The source migrations below identify changes that can affect untracked Rust clients.

## Milestones

- [x] **M1 — Architecture and API review.** Map normal and development dependencies, exported items, CXX entry points, features, and callers. Review crate ownership before selecting internal changes. Record exceptions and compatibility checks.
- [x] **M2 — Foundations.** Review types and codecs, VDF/VRF primitives and native configuration separately. Consolidate repeated rules at the lowest existing owner. Exercise canonical vectors and invalid inputs.
- [x] **M3 — Persistence and protocol.** Review storage and consensus one at a time. Trace publication, restart, historical reads, validation and state ownership. Keep persistent bytes and rejection behavior stable.
- [x] **M4 — EVM and application execution.** Review EVM rules and the production execution owner separately. Trace journal effects, ordered transitions, host services and fixture-only APIs. Verify gas, execution results and restart.
- [x] **M5 — Native boundary.** Review bridge modules and generated bindings against actual shim callers. Consolidate conversions and wiring where the ownership is clear. Verify the bridge inventory and native tests.
- [x] **M6 — Integration and delivery.** Run the locked all-feature workspace suite, authored-source audit and relevant native tests. Review the final diff against the contracts and previous failure record. Commit the closeout, merge to main and verify the remote revision.

## Crate contracts

| Crate | Responsibility and external contract |
| --- | --- |
| rustaxa-types | Shared domain values, validation at construction and canonical encoding. Consumers rely on scalar ranges, wire bytes and hashes across adapter and storage boundaries. |
| rustaxa-vdf | Generate and verify delay and randomness proofs and compute sortition results from explicit inputs. Preserve compatibility with existing proofs and configuration. |
| rustaxa-native-config | Carry the immutable selected configuration across CXX and validate inputs at the native boundary. The application selects the network and owns startup. |
| rustaxa-storage | Own physical key layouts, RocksDB handles and atomic persistence. Expose readers, repositories and state-transition capabilities with explicit errors and access restrictions. |
| rustaxa-consensus | Own deterministic Taraxa protocol decisions, FinalChain and consensus services. Consume configuration and storage capabilities and expose typed decisions, transitions and effects. |
| rustaxa-evm | Execute EVM transaction and contract rules against a state interface. Return execution outcomes and journal changes. The caller controls publication. |
| rustaxa-execution | Compose consensus, EVM and storage into ordered period execution, queries and production lifecycle operations. Preserve admission, commit and recovery preconditions. |
| rustaxa-bridge | Adapt shim calls and host callbacks to Rust owners through CXX. Preserve signatures, handle lifetimes, payloads and error translation at the native boundary. |

## Work method

Use the API reviewer for cross-crate contracts, Rust engineers for module inventories and implementation, and an independent reviewer for integration. Review all eight crates first. For each crate, record the chosen change, retained boundaries, callers and validation. Stage and commit distinct batches with the repository hook. Detailed inventories and test logs are under `/home/devbox/artifacts/rustaxa-cleanup/crate-contracts/`.

## Dependency and public API review

The production graph is acyclic. Types, VDF and native-config have no workspace dependencies. Storage and EVM each depend on types. Consensus depends on types, storage, VDF and native-config. Execution composes consensus, EVM, types, storage and native-config. Bridge depends on execution, consensus, storage, types and native-config. EVM tests additionally open storage and use consensus fixtures. Execution tests enable the synthetic fixtures on its consensus and storage dependencies.

| Interface reviewed | Decision |
| --- | --- |
| Domain models and codecs | Keep domain-specific signing preimages, RLP shapes and errors with their owners. Centralize the identical Keccak-256 primitive and reuse it in producers. |
| Proofs and configuration | Keep VRF/VDF encoding, verification order and the native selected-config capability. Share proof mechanics and transfer the already-owned bootstrap data into startup. |
| Storage and consensus | Keep raw storage access for repository and diagnostic consumers. Give FinalChain publication one input shape and distinguish preparation from commit. Use typed repository operations for PBFT finalization. Preserve public consensus import paths used by applications and replay tools. |
| EVM and execution | Keep transaction, system-call and trace semantics distinct. Centralize common admission and stateless dispatch. Require the corrected simulation binding at construction. Separate fixture preparation from production clients. |
| Native boundary | C++ consumes generated headers from two archive roles. Keep the CXX signatures, opaque handles and selected-config validation. Make consensus compute published vote admission facts for both native and bridge consumers. |

The baseline API inventory covers 1,121 tracked Rust source files, 73 generated Rust-export signatures and 289 native call sites. It includes public declarations, inherent methods, trait implementations, reexports, feature gates and generated CXX signatures. Visibility alone does not establish reachability. The review also traced production imports, development consumers, replay tools and native call sites. The detailed records are in `api-inspection/`, `foundations.md`, `state.md`, `machine.md` and `interop.md` under the evidence directory.

## Interfaces for callers

| Crate | Entry points and caller obligations |
| --- | --- |
| types | DAG, PBFT, pillar and transaction consumers pass protocol bytes to their respective decoders. Each codec owns its signing preimage and its treatment of an invalid signature. Use `keccak256` for the digest of an already constructed byte string. |
| vdf | Consensus uses `prove_vdf_sortition` and the verification adapters for DAG proofs. Supply the selected parameters and preserve cancellation when proposing. Keep malformed-input errors distinct from a failed proof. The low-level prover and verifier remain available for their direct consumers. |
| native-config | The native factory transfers a unique configuration handle to `bind_selected_production_config`. Null input and a zero schema major fail binding. Consumers borrow the sealed Rust snapshot. The C++ bootstrap structure moves once. Later startup stages still share the Rust snapshot. |
| storage | Use the typed repositories for index reads and writes. Pass canonical payloads to `FinalChainBlockPublication`. `prepare_block` returns an uncommitted batch and `write_block` persists it. A missing optional sidecar leaves that row unchanged. The diagnostic binary remains a library consumer. |
| consensus | Use the application network and query interfaces for ingress and reads. The scheduler owns protocol decisions. PBFT persistence checks the exact existing row before retrying a write. A vote admission report supplies the published transport facts to native effects and CXX. |
| evm | The top-level call and create functions accept a state view and execution profile. Select the entry point for a transaction, system call or trace. The default stateless precompile classifier follows activation at the selected fork. Explicit dispatch retains its existing semantics. |
| execution | Open the qualified store pair through `ProductionApplication::open_existing` and obtain query, network or admin clients from the owner. The scheduler owns verified publication. Corrected simulations require a bound native session. Fixture-only preparation uses the integration feature. |
| bridge | C++ owns the boxed application and the returned query and network clients. The scheduler borrows its process, signer and transport callbacks for the synchronous run. Generated carriers preserve presence flags and distinguish an absent admission from a rejected vote. |

## Rust source migrations

- Storage clients that used a DPoS-only, execution-status or full rewards publication overload now supply a `FinalChainBlockPublication` to `write_block` or `prepare_block`. The simple header and two-snapshot writers remain. The physical account commitment encoder is internal to storage.
- Execution clients that call `prepare_transition`, `prepare_certified_transition`, `prepare_verified_certified_transition` or `check_candidate_transactions` on the owner need `production_integration_test`. Production callers use the scheduler. A generic probe no longer implements the corrected-simulation trait. The execution owner creates the bound implementation.
- The generated CXX headers and the on-disk and wire formats keep their existing contracts. The available replay tools and workspace consumers were checked. Private downstream Rust repositories were outside this checkout.

## Boundaries retained after review

- Consensus has the broadest Rust API. The application, network and query types are the production entry points. Lower-level PBFT and DAG modules also serve the scheduler, tests and replay code. Keep those working module paths. The crate-private DAG service lost four unused wrappers for order calculation, frontier snapshots, proposer tip selection and persistence counters. The underlying graph and proposer operations remain with their owners. Moving them to a new crate would first require separating their shared publication and recovery authority.
- Storage returns its coordinated backend type from seven repository accessors. Diagnostics and consensus batch operations use those types. Keep the accessors and typed read and write scopes. The prepared batch remains with its coordinating caller until commit.
- Keep the ordinary EVM execution driver, the system transaction entry point and the trace interfaces. These paths have different admission and observation requirements. Keep independent test expectations for canonical hashes, fee handling and stored bytes.
- Keep the bridge's separate host-callback archive. Leaf storage clients must link without supplying the application's process and transport symbols. Native-config exposes a sealed Rust snapshot and read-only access to its selected inputs.

## Integrated verification

- The locked all-feature Rust workspace passed 2,315 tests, with one ignored. The pre-commit checks ran formatting, Clippy, default workspace tests and both inventory guards. The source-size audit passed for 1,125 files. The largest was 19,997 bytes. The Rust workspace JSON fixtures retained their baseline bytes.
- The rebuilt Rust storage runner matched all 52 entries from the retained C++ reference runner. All four native storage bridge tests passed. The offline App, production owner and concurrent lifecycle tests passed against the integrated libraries. Ten C++ VDF, VRF and sortition tests passed.
- All six generated CXX headers matched the pre-refactor headers byte for byte, including native-config. The bridge kept 72 Rust exports and seven opaque handles. The separate native-config binding accounts for the 73rd export in the workspace inventory. The bridge line budget fell from 4,504 to 4,490. The C++ static target passed.
- The production Release build disabled the integration fixture and opened a copy of the existing qualified store. HTTP RPC returned block 4 with hash `0x92c453b40c95026d5650af4b59df94201cc953189c9533b463a3e54a86e2eb99` before and after restart.
- The native consensus suite passed 14 of 15 cases. The existing markerless rebuild fixture again stopped at its missing RPC port. Rust service tests cover accepted, duplicate, unpublished and slashing vote outcomes. The native network classification tests do not assert every returned flag. The independent review found no runtime regression.
