# Rust crate review inventory

Use this inventory to review every workspace crate for correctness, cost, and maintainability. At the initial review revision `3b6b10f4e`, the workspace contained nine crates and 1,157 tracked Rust files. Earlier reviews provide evidence for specific decisions. Recheck those decisions when their callers, contracts, or costs have changed. [Previous crate review](rust_crate_refactor.md) · [Cleanup backlog](rewrite_cleanup_backlog.md)

## Review queue

The first review covers storage. The remaining queue lists shared types through application and native clients. File counts include tracked Rust tests, benchmarks, and build scripts. The five rows added at `0d6341c1a` use counts from that revision. Earlier rows retain their baseline counts. Each row names a place to start the review. A crate is complete when every tracked source file has a recorded disposition.

| Crate | Rust files | First path to trace and result to preserve | Review status |
| --- | ---: | --- | --- |
| rustaxa-types | 32 | Follow a signed transaction through its codec to the hash used by a caller. Check canonical bytes and malformed inputs. | [Reviewed, three protocol decisions open](rust_types_review.md#protocol-decisions-for-separate-review) |
| rustaxa-vdf | 18 | Follow DAG sortition proof generation and verification. Check proof bytes, weight or difficulty, and cancellation where supported. | [Reviewed, compatibility decisions recorded](rust_vdf_review.md#compatibility-decisions) |
| rustaxa-config | 26 | Follow a setting from node arguments and operator files to the selected configuration used at startup. Check precedence and errors. | [Reviewed, PBFT timing resolved in consensus](rust_config_review.md#consensus-follow-up) |
| rustaxa-pbft-voting | 12 | Follow a signed vote into validation. Check its decision, weight, and instruction to record a replay marker. | [Reviewed, compatibility decisions recorded](rust_pbft_voting_review.md#protocol-decisions-for-separate-review) |
| rustaxa-storage | 91 | Follow a FinalChain publication through its batch write and reopen. Check stored bytes, atomicity, and historical reads. | [21 findings addressed](rust_storage_review.md#implementation-record) |
| rustaxa-evm | 105 | Follow a reverting call through the driver and journal. Check gas, return data, and which state changes survive. | [Reviewed, trace follow-up](rust_evm_review.md#follow-up) |
| rustaxa-consensus | 830 | Follow an incoming vote through admission to a scheduler effect. Review the remaining subsystems in module groups, including DAG, PBFT, FinalChain, transactions, network, and recovery. | [Reviewed, including C09 and the P07–P08 compatibility decisions](rust_consensus_review.md) |
| rustaxa-execution | 25 | Follow a certified period through execution and publication. Check receipt order, resulting state, and the next read. | [Reviewed, E10 resolved with Go-compatible revert bytes](rust_execution_review.md#x06-stateapi-publication-and-recovery) |
| rustaxa-arena | 5 | Follow a value through a network handoff queue. Check slot ownership, capacity exhaustion, and when a slot can be reused. | [Reviewed](rust_arena_review.md) |
| rustaxa-network | 23 | Follow a peer packet from transport decoding to delivery. Check framing, queue limits, disconnects, and peer cleanup. | [Reviewed](rust_network_review.md) |
| rustaxa-bootnode | 4 | Follow a configured seed into peer discovery. Check identity persistence across restart and reuse of network discovery code. | [Reviewed](rust_bootnode_review.md) |
| rustaxa-public-api | 58 | Follow a JSON-RPC call over HTTP and WebSocket. Check response and error parity, subscriptions, and connection cleanup. | [Reviewed](rust_public_api_review.md) |
| rustaxad | 12 | Follow validator startup from command-line arguments to running services and shutdown. Check partial startup failures and resource cleanup. | [Reviewed](rustaxad_review.md) |
| rustaxa-bridge | 18 | Follow a native query from its shim through CXX to its Rust owner and back. Check handle lifetime, presence flags, and error translation. | Deferred. The Cargo validator has no production dependency on this crate. |

## Review checklist

Apply these questions to each module group. Record a finding only when a source location, caller, or measurement supports it.

| Look for | Questions to answer |
| --- | --- |
| Duplicate rules and work | Which callers implement the same rule or compute the same value? Do they agree on invalid inputs, fork rules, and error order? Can both call the existing owner? Keep independent test oracles. |
| Algorithms and data structures | How does work grow with blocks, votes, accounts, or queue depth? Look for nested scans, repeated sorting, linear membership checks, and unbounded caches. Check ordering requirements before changing a collection. |
| Allocation and I/O | Trace copies, clones, intermediate collections, encoding, hashing, database reads, and writes on frequent paths. Can a caller borrow, move, stream, or batch data while preserving lifetime and atomicity? |
| Idiomatic Rust and clarity | Do ownership, slices, iterators, enums, pattern matching, and Result or Option express the operation directly? Check needless reference counting, interior mutability, boolean modes, and conversions. Prefer the form that makes control flow clear. |
| Complexity and responsibility | Does each step have a distinct purpose? Trace forwarding methods, broad context structs, long parameter lists, deeply nested branches, and traits with one trivial implementation. Retain an abstraction when a caller or invariant needs it. |
| Module and crate boundaries | Where does the behavior belong, and which callers need it? Consider a module move, crate split, or merger. Identify the owning type, changed imports, dependency direction, feature and native link effects, and the concrete benefit before moving code. |
| API surface and dependencies | Check public exports, reexports, feature gates, dependency features, build scripts, and lint exemptions against production, test, replay, bench, and native consumers. Check external contracts before removing an apparently unused API. |
| Types, bytes, and errors | Check units, integer widths, overflow, invariants, canonical bytes, and distinctions between absent, invalid, and empty data. Trace panics, discarded errors, and partial writes back to reachable inputs. |
| Concurrency and recovery | Check lock scope and order, work done under locks, cancellation, retries, and cache publication. Can readers see partial state? Can the next operation safely proceed after a failure or restart? |
| Unsafe Rust and FFI | Identify who owns each buffer or handle and how long it lives. Check unsafe preconditions, thread access, callback lifetime, generated signatures, and translation of errors across CXX. |
| Tests and documentation | Do tests exercise real callers, failure paths, and independent expected results? Check duplicate fixtures, timing-dependent assertions, and stale comments. Keep examples and public contracts consistent with behavior. |

## Coverage and findings

1. At the start of a crate, record the revision and run `git ls-files -- rust/crates/<crate>` from the repository root. Group paths by module or target. Include manifests, build scripts, tests, benches, and the fixtures or generated inputs they consume. For a generated artifact, review its source and generation step.
2. Under the crate's name below, list the exact files or directory groups, the caller, and the observable result. Mark each group pending, reviewed with no finding, or reviewed with finding IDs. For directory groups, name any pending exceptions. Trace one representative input through its consumer before proposing changes.
3. Give each finding a stable ID. Record its location, evidence, impact, proposed action, and acceptance check. Rank findings by effect on callers, frequency, and confidence. For a suspected performance issue, identify the workload and metric. Use comparable before-and-after measurements for a speed or memory claim.
4. Record the decision for each finding as fix, retain, or defer, with the reason. Link the change and check results for a fix, or the open question and next action for a deferral. Link a cross-crate finding from each affected group and identify one implementation owner.
5. Before marking a crate reviewed, compare the coverage entries with its tracked paths and inspect changes since the review revision. Use the affected contract to select implementation checks, including the storage gate for storage changes. Review completion and fix delivery are tracked separately. [Rewrite validation strategy](rewrite_validation_strategy.md#choose-evidence-by-contract)

### Review records

| Crate | Reviewed revision | Coverage and decisions |
| --- | --- | --- |
| rustaxa-storage | `3b6b10f4e` | All 94 baseline files. [Storage findings, implementation, and checks](rust_storage_review.md). [Block transaction list reads](rust_public_api_review.md#block-read-measurements) |
| rustaxa-types | `65035efec` | All 50 baseline files. [Types findings, caller changes, and checks](rust_types_review.md). [Shared recovery used by voting](rust_pbft_voting_review.md#findings-and-fixes). [Shared intrinsic gas calculation used by EVM admission](rust_evm_review.md#findings-and-decisions) |
| rustaxa-vdf | `2934e9830` | All 19 baseline files. [VDF findings, caller changes, and checks](rust_vdf_review.md) |
| rustaxa-config | `d26e54cb7` | All 32 baseline files. [Config findings, compatibility and checks](rust_config_review.md) |
| rustaxa-pbft-voting | `24cc006d1` | All 13 baseline files. [Voting findings, production caller and checks](rust_pbft_voting_review.md) |
| rustaxa-evm | `94ccbc88a` | All 114 baseline files. [EVM findings, revert replay and checks](rust_evm_review.md) |
| rustaxa-execution | `7a86186d7` | All 27 baseline files. [Execution findings, StateAPI compatibility and checks](rust_execution_review.md). [Block transaction list reads](rust_public_api_review.md#block-read-measurements) |
| rustaxa-consensus | `b14f546f4` | All 862 baseline paths. [Consensus findings, production callers and validation](rust_consensus_review.md). [Block transaction list reads](rust_public_api_review.md#block-read-measurements) |
| rustaxa-arena | `0d6341c1a` | All 6 baseline files. [Handle safety, dependencies, and benchmark resource use](rust_arena_review.md) |
| rustaxa-network | `bc60eea23` | All 24 baseline files. [Peer lifetime, discovery replies, and socket-host checks](rust_network_review.md) |
| rustaxa-bootnode | `eb65cc53b` | All 5 baseline files. [Wallet diagnostics, seed selection, and restart](rust_bootnode_review.md) |
| rustaxa-public-api | `06cc36022` | All 59 baseline files. [Stored receipts, block reads, GraphQL selections, and RPC metric limits](rust_public_api_review.md) |
| rustaxad | `5d873ad6d` | All 13 baseline files. [Validator startup, log archive permissions, and observation delivery](rustaxad_review.md) |
