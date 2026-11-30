# Consensus module and crate plan

The six milestones are complete. The [implementation record](#implementation-record) lists the resulting module and crate contracts.

The plan below was reviewed at `22c3f6f53`. Keep `rustaxa-consensus` as the application-facing crate. Start with internal PBFT vote rules. Evaluate a separate voting crate after those rules compile behind an API with explicit inputs. FinalChain is the strongest later candidate for a separate crate because both consensus and execution consume it. Its publication and recovery contracts need more work before a move.

## Callers and dependency direction

- **Production composition.** The [bridge factory](../rust/crates/rustaxa-bridge/src/production_ffi.rs) opens the [execution owner](../rust/crates/rustaxa-execution/src/production_owner.rs). The owner uses the bound consensus application. The [consensus root](../rust/crates/rustaxa-consensus/src/consensus_application.rs) holds shared storage, FinalChain, PBFT, DAG/transaction, runtime, ingress and network owners. Startup restores sibling services before exposing the live root. Preserve that lifetime and publication order.
- **Execution.** The execution crate imports consensus directly for the production owner, prepared transitions, native sessions, DAG gas, queries and ingress. Its [native adapter](../rust/crates/rustaxa-execution/src/native.rs) uses FinalChain session capabilities. Its [period transition](../rust/crates/rustaxa-execution/src/production_transition.rs) combines consensus inputs with EVM and storage. Moving consensus FinalChain code into the existing execution crate would create a reverse dependency if consensus kept calling it.
- **Native boundary.** The bridge is also a direct consensus consumer. Its [query](../rust/crates/rustaxa-bridge/src/query.rs), [network](../rust/crates/rustaxa-bridge/src/network.rs) and [host-port](../rust/crates/rustaxa-bridge/src/consensus_host_ports.rs) adapters use consensus types. Keep the historical and production paths buildable. Keep CXX clients on their current application handles.
- **Tests and features.** The only other direct workspace consumer is EVM through a development dependency. Its integration tests use synthetic consensus fixtures. Execution also enables synthetic fixtures for tests. Consensus forwards both `synthetic-fixtures` and `production_integration_test` to storage. Check the default dependency graph separately from the all-feature test graph.
- **Outgoing dependencies.** At the baseline, consensus depended directly on four workspace crates: types, VDF, rustaxa-config and storage. It now also depends on PBFT voting. Cryptographic proof primitives already have an owner in VDF. Canonical shared data and codecs already have an owner in types. Durable keys, batches and snapshots belong in storage.

## Proposed module boundaries

These names describe target responsibilities. Move one cohesive family per batch and keep existing public import paths through reexports while callers migrate.

| Family | What belongs together | What stays across the boundary |
| --- | --- | --- |
| Application and runtime | Bootstrap, bound configuration, lifecycle, scheduler, signing and transport ports. The application network and query facades expose operations that can span siblings. | PBFT and DAG services own protocol state. Execution owns EVM invocation and the paired-store application. The bridge owns CXX translation. |
| PBFT vote rules | Vote kind, canonical vote inspection, signatures, sortition and validation against supplied facts. Add generation and payload rules where they use the same vote representation. | Keep replay-cache lifetime, verified-vote insertion, slashing submission, persistence and gossip dispatch with their state owners. Preserve distinct issuer, verifier and host-signing interfaces. |
| PBFT round and service | Manager, chain, readiness, leader selection, proposals, vote progression, sync, period queue and finalization orchestration. Keep pure decisions in submodules. | The [PBFT service](../rust/crates/rustaxa-consensus/src/pbft/service.rs) composes manager, chain, verified votes, slashing, pillar and network state. It retains the authority to apply decisions. FinalChain supplies execution facts and storage commits the approved batches. |
| DAG and transactions | DAG graph, verification and proposer logic form one family. Pool, queue, packing and transaction lookup form a sibling family. Keep the [DAG/transaction service](../rust/crates/rustaxa-consensus/src/dag_transaction_service.rs) as their common coordinator. | Keep joint admission, lock ordering, fee/nonce checks and finalization cleanup at their current coordination boundary. The pure queue alone has no demonstrated need for a package. |
| FinalChain and native state | FinalChain history and reads, native sessions, DPoS reward graph, projection and native execution planning. For example, [native custody](../rust/crates/rustaxa-consensus/src/final_chain/native_session/custody.rs) uses the reward graph's node and key types. | Keep the PBFT certificate decision and application-level publication authority above this family. Keep raw DB encoding in storage. Separate deterministic reward calculations from storage-backed stats and publication before moving either. |
| Pillar and network | Group pillar chain, votes and pillar service code as a protocol family. Group network packet parsing, ingress reports and effect construction behind the application network facade. | PBFT owns the live pillar service and admission decisions. Network consumes those decisions. The host owns peer transport. Splitting packet handlers into a crate now would carry live service dependencies across the boundary. |

## Milestones and acceptance checks

1. **Map and pin the first boundary.** For the first batch, record the named consumers of each moved vote type or function, including root reexports in `lib.rs` and `pbft_exports.rs`. Use `cargo tree --manifest-path rust/Cargo.toml -i rustaxa-consensus -e normal` for shipping edges and repeat with `-e normal,dev` for test edges. Follow reexports to their definitions. Textual import counts alone miss use through a facade.
2. **Make PBFT voting a coherent internal module.** Start with `PbftVoteType`, defined at the baseline in [verified_votes.rs](../rust/crates/rustaxa-consensus/src/verified_votes.rs). At the baseline, both [validation](../rust/crates/rustaxa-consensus/src/pbft_vote_validation.rs) and [generation](../rust/crates/rustaxa-consensus/src/pbft_vote_generation.rs) imported it from that state-owner module. Put the type with the vote rules, preserve its discriminants and old path, then move canonical inspection and validation in a separate commit. Leave `VerifiedVotes` and its reward-round queries in place. Compare signed bytes, recovered identities, weights, malformed-input statuses and existing sortition vectors.
3. **Decide whether voting warrants a crate.** Trace the resulting API from verification, proposal generation and network admission. Extract only if those callers can depend on rules and supplied facts without a dependency back to consensus, RocksDB, the application or signing callbacks. Check that the boundary removes a real dependency or permits independent testing that the module cannot already provide. Otherwise finish with the internal module. Build default, integration-feature and all-feature consumers before retiring any compatibility path.
4. **Organize stateful families without changing the lifetime graph.** Move round management, DAG, transactions, pillar and ingress in separate batches. For each batch, identify the owner of each lock and the point where a decision becomes durable. Keep retry, rejection and partial-publication tests intact. Verify single and bundled vote ingress, proposal packing, DAG admission and interrupted finalization through their existing service entry points.
5. **Prove the FinalChain boundary before proposing a Cargo move.** Trace execution's native session and historical-query imports in one direction and FinalChain's consensus imports in the other. Start with [prepared FinalChain publication](../rust/crates/rustaxa-consensus/src/final_chain/owner_publication.rs) and the [certified PBFT publication path](../rust/crates/rustaxa-consensus/src/pbft/service/owner_publication.rs). Write down who validates the certificate, prepares each batch, commits it and restores caches after interruption. Extract a crate only when FinalChain can sit below both callers without a dependency on PBFT or the execution owner. Compare durable rows and current-height block, balance and receipt before and after restart.
6. **Close each move at its real consumers.** Run the affected package tests, default and feature-selected builds, bridge inventory and source-size checks. For a changed native path, build the Rust-enabled bridge and offline production-owner target and run their focused tests. For a changed publication boundary, run the storage bridge and storage differential checks. Compare generated CXX headers when an exposed Rust type moves. Preserve the known markerless-rebuild fixture failure as a separate baseline.

The implementation record below gives the outcome of the extraction checks.

## Implementation record

### Voting

The workspace now has a ninth crate, [rustaxa-pbft-voting](../rust/crates/rustaxa-pbft-voting/src/lib.rs). Its workspace dependencies are types and VDF. It owns the vote-kind discriminants, canonical wire inspection, generation, sortition, validation against supplied facts and optimized bundle payloads. The consensus entry point is `pbft::voting`. The existing validation, generation, payload, verified-vote and crate-root import paths still work.

| Caller | Rule it uses | State or authority retained by caller |
| --- | --- | --- |
| Bridge query and execution query client | Convert a vote-kind byte and request votes of that kind | The query client reads the application owner's live state. |
| PBFT service, proposal selection and period queue | Inspect canonical envelopes, check signer and weight, and inspect bundle members | Consensus supplies FinalChain and committee facts, owns replay state, records accepted votes and applies progress. |
| Runtime vote generation and payload construction | Prepare the vote preimage, construct the vote and encode its payload | The runtime obtains wallet facts and coordinates signing and transport. |
| Network packet ingress | Decode vote or bundle bytes and consume the admission result | The service owns insertion and slashing. The network facade queues transport effects. |

Both production Cargo callers still depend on consensus. The reason to extract the voting crate is independent verification. Its 30 tests ran in a clean target with unavailable RocksDB headers and libraries. A before-and-after comparison of 20,424 bytes covered vote kinds, signed and weighted encodings, recovered keys, sortition output, weights and malformed input. Run the independent suite with `cargo test --locked --manifest-path rust/Cargo.toml -p rustaxa-pbft-voting`.

### Stateful families

| Current owner | Responsibility preserved during the move |
| --- | --- |
| [PBFT](../rust/crates/rustaxa-consensus/src/pbft.rs) | The PBFT service still owns round progression, proposals, verified votes, sync and finalization. Each operation retains its original lock order. Prepared successors become live after the durable writes for that operation. |
| [DAG](../rust/crates/rustaxa-consensus/src/dag.rs) and [transactions](../rust/crates/rustaxa-consensus/src/transaction.rs) | The common DAG/transaction service still coordinates DAG, sortition and transaction locks. Add-block stages graph rows, transaction rows and counters in one batch before installing memory state. Packing releases guards around external calls and checks its retained cursor on return. |
| [Pillar](../rust/crates/rustaxa-consensus/src/pillar.rs) | Chain and vote services retain their period guards and generation checks. PBFT still owns the live pillar service. |
| [Network](../rust/crates/rustaxa-consensus/src/network.rs) | Packet policy, the service and its application facade share a namespace. Application ingress still coordinates cross-domain DAG and transaction admission. CXX uses the same handles for single and bundled vote packets. |

### FinalChain decision

FinalChain stays inside consensus. Execution consumes its native sessions and historical reads, while FinalChain publication takes consensus-owned execution requests, PBFT vote information and DAG facts. A crate below consensus would currently need a dependency back to its caller. The internal DPoS reward graph moved under its sole production owner, [FinalChain](../rust/crates/rustaxa-consensus/src/final_chain.rs).

1. The bound application verifies certificate bytes, signers, the target and aggregate weight against the preceding period's DPoS facts. It checks the retained inputs again before publication.
2. FinalChain prepares the header, receipts, indexes, snapshots, rewards and cache successor. The DAG/transaction and PBFT services add their updates to the same primary batch. The bound application validates the paired transition and owns the publication permit.
3. [Storage](../rust/crates/rustaxa-storage/src/application_control/publication/concrete.rs) persists the primary intent, stages the concrete marker, commits the concrete successor, then commits the primary batch and removes the intent. The application installs caches and service successors under the retained scope.
4. Restart resolves any pending intent against the paired stores before exposing clients. The application restores the durable head, native caches, votes and transaction state. A future extraction must preserve one owner for certification and one coordinated publication sequence.


### Verification and remaining fixture failures

- The locked all-feature workspace passed 2,316 tests, with one ignored. Both shipping consumers compiled with default features and the bridge compiled with the integration feature. A compiled test-harness comparison retained all 1,729 baseline consensus test names by final function name and multiplicity across consensus and voting. The new vote-kind case covers all 256 byte inputs.
- Rustdoc inventories for default, integration, synthetic fixtures and all features retained every baseline public path and alias identity. The all-feature inventory covered 11,026 baseline paths and members. Canonical family names add paths to existing definitions. The comparison checked item kinds and discriminants. Separate external-client compile checks covered vote-type interchangeability and the visibility of seven private capabilities.
- All six generated CXX headers were byte-identical. The storage runners agreed on all 52 entries. Four storage bridge tests and all three native App, owner and concurrent-lifecycle cases passed. The App checks include paired-store contents and current-height block, balance and receipt reads. A production Release daemon opened a qualified store and returned the same block-4 hash over HTTP before and after restart.
- After the RPC fixture repair, the original native network test passed, including five consecutive repeat runs. It exercised PBFT sync effects and their order, single and bundled PBFT and pillar packets, malformed input, facade lifetime, and same-lane executor serialization.
- Fresh production startup and restart are covered by the [release restart test](../tests/py/node_configuration_restart.py).
  The native rebuild fixture seeds both stores. Explicit rebuild still fails with `PRODUCTION_EXISTING_STATE_REQUIRED`.
  See the [production validation contract](rewrite_validation_strategy.md).
- The source-size check passed for all 1,132 checked files under `rust/`. The largest was 19,997 bytes. The detailed per-symbol caller map, dependency trees, test commands, probe bytes and header hashes are under `/home/devbox/artifacts/rustaxa-cleanup/consensus-layout/`. The independent API comparison is in `api-review/review.md`; the native ingress reproduction is in `native-ingress-smoke/results.md`.
