# Rust crate contracts and refactoring milestones

Baseline `fb47bcde8` contains eight workspace crates. Preserve canonical encodings, historical database reads, consensus results, current-height RPC, and native bridge signatures. Existing public paths with supported callers remain usable. Check tests, feature builds, native consumers, benches and replay tools before narrowing an interface.

## Milestones

- [x] **M1 — Architecture and API review.** Map normal and development dependencies, exported items, CXX entry points, features, and callers. Review crate ownership before selecting internal changes. Record exceptions and compatibility checks.
- [ ] **M2 — Foundations.** Review types and codecs, VDF/VRF primitives and native configuration separately. Consolidate repeated rules at the lowest existing owner. Exercise canonical vectors and invalid inputs.
- [ ] **M3 — Persistence and protocol.** Review storage and consensus one at a time. Trace publication, restart, historical reads, validation and state ownership. Keep persistent bytes and rejection behavior stable.
- [ ] **M4 — EVM and application execution.** Review EVM rules and the production execution owner separately. Trace journal effects, ordered transitions, host services and fixture-only APIs. Verify gas, execution results and restart.
- [ ] **M5 — Native boundary.** Review bridge modules and generated bindings against actual shim callers. Consolidate conversions and wiring where the ownership is clear. Verify the bridge inventory and native tests.
- [ ] **M6 — Integration and delivery.** Run the locked all-feature workspace suite, authored-source audit and relevant native tests. Review the final diff against the contracts and previous failure record. Commit the closeout, merge to main and verify the remote revision.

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

The baseline API inventory covers public declarations, inherent methods, trait implementations, reexports, feature gates and generated CXX signatures. Visibility alone does not establish reachability. The review also traced production imports, development consumers, replay tools and native call sites. The detailed records are in `api-inspection/`, `foundations.md`, `state.md`, `machine.md` and `interop.md` under the evidence directory.
