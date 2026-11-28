# Rust crate contracts and refactoring milestones

Baseline `fb47bcde8` contains eight workspace crates. Preserve canonical encodings, historical database reads, consensus results, current-height RPC, and native bridge signatures. Existing public paths with supported callers remain usable. Check tests, feature builds, native consumers, benches and replay tools before narrowing an interface.

## Milestones

- [ ] **M1 — Architecture and API review.** Map normal and development dependencies, exported items, CXX entry points, features, and callers. Review crate ownership before selecting internal changes. Record exceptions and compatibility checks.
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
