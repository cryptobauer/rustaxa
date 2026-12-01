> Historical rewrite plan. The Cargo workspace now owns the validator and bootnode. For current build and test commands, use the [build guide](doc/building.md).

# Rust Rewrite Plan

This is the consolidated plan for progressively replacing C++ internals with Rust while keeping the node buildable, testable, and syncable with upstream.

The [Rust crate contracts and refactoring record](doc/rust_crate_refactor.md) lists the supported entry points, dependency direction and Rust API migrations. The [consensus module plan and implementation record](doc/consensus_module_plan.md) covers the PBFT voting crate, service families and FinalChain ownership.

## Objectives

- Keep upstream C++ sync practical through a pure-C++ validation gate.
- Preserve protocol, wire, storage, RPC, and explicitly named external API behavior while allowing Rust-enabled `main`
  to retire internal C++ consensus manager APIs aggressively.
- Move high-value storage and FinalChain paths first.
- Use existing Rust rewrite implementations as aggressively as correctness allows, so each slice moves production routing
  toward the long-term goal of complete Rust ownership rather than rebuilding orchestration in C++.
- Keep Rust APIs type-safe, throughput-conscious, and unit-testable.
- Validate protocol and public contracts at their consumers. Use independent vectors or replay for protocol rules,
  C++ comparisons for legacy-defined behavior, and native Rust tests for internal invariants.

## Branch and Gate Model

| Branch | Role | Rule |
| --- | --- | --- |
| `upstream-main` | Upstream mirror | Clean 1:1 upstream C++ mirror; no local commits. |
| `cpp-reference` | Validation gate | C++ code plus integration hooks; verify with `RUSTAXA_ENABLE=0`. |
| `main` | Rewrite branch | Primary Rust rewrite branch and future source of truth. |

The normal upstream flow is:

1. Update `upstream-main` from upstream.
2. Merge `upstream-main` into `cpp-reference`.
3. Preserve shim/`#ifdef` structure while updating legacy C++ logic.
4. Build and test `cpp-reference` in pure C++ mode.
5. Merge `cpp-reference` into a temporary sync branch from `main`.
6. Port changed logic to Rust.
7. Validate Rust-enabled mode and merge to `main`.

When Rust feature work on `main` touches C++ intersection files, carry the relevant C++ side back to `cpp-reference`:

```bash
make cpp-intersection-list
make cpp-reference-apply-intersection FROM=<base_sha> TO=<tip_sha>
```

## Architecture Direction

Use thin adapters at genuine C++ boundaries and idiomatic Rust composition internally.

Core rules:

- Rust-enabled `main` is a cutover target, not a compatibility replica of the upstream internal class graph. Internal
  C++ consensus manager APIs, constructors, callbacks, events, locks, object-returning methods, and partial feature
  combinations may be changed or deleted after their production callers migrate.
- Compatibility is guaranteed for protocol-visible behavior, canonical encodings, durable data, RPC/public contracts,
  and the explicitly named external boundaries below. A historical C++ type or method is not a compatibility contract
  merely because tests or another internal manager still use it.
- Pure-C++ reference behavior remains available through the untouched upstream implementations and the
  all-Rust-disabled validation route. It does not require Rust-enabled production to expose matching internal classes.
- New shims are exceptional. Before adding one, prove that a named external C++ client cannot use an existing query,
  transport, execution, bootstrap, admin, or signing adapter. A temporary shim must have a normal roadmap issue,
  deletion condition, and owner.
- When a named external client still requires an upstream-owned C++ class, use the overlay shim pattern: header overlay
  plus a standalone facade, with the untouched implementation selected only for pure-C++ mode. Prefer this over
  scattered inline `#ifdef` edits.
- Do not create a full class overlay solely to preserve internal C++ architecture. Migrate internal callers to a native
  application API and delete the class from Rust mode. When an approved overlay is required, before adding behavior to an
  upstream-owned C++ class, create or extend the class overlay (`shims/<class>_shim/include/.../<class>.hpp`), compile
  the legacy implementation as `<Class>Old`, and keep Rust routing, shim-only helper methods, temporary stubs, and
  parity scaffolding in shim-owned files. Do not add Rust-only methods, `ForRust` hooks, bridge includes, or scattered
  `#ifdef` branches to original upstream headers/sources unless the task owner explicitly approves a temporary guarded
  hook. Closeout for touched upstream-owned files should include `git diff upstream-main -- <original C++ paths>`; the
  expected result is empty or an explicitly documented temporary exception.
- Hard rule: when a dependency or subsystem already has a Rust rewrite path, new rewrite work should leverage that Rust
  implementation directly instead of re-centering behavior in C++. Prefer extending Rust crates, bridges, and shim-owned
  Rust handles over adding C++ orchestration or C++ data materialization, unless a concrete blocker is documented and
  accepted by the task owner.
- Tests do not justify production compatibility surface. Move behavioral tests with their native Rust owner; bridge
  tests cover CXX conversion, lifetime, error mapping, and externally observable parity. Test-only CXX exports are
  forbidden unless explicitly allowlisted as conformance boundaries.
- Rust production uses one supported application composition. Granular rewrite flags and partial-service factories are
  migration scaffolding to remove, not configurations that the final Rust architecture must preserve.
- Rust production constructs one `ProductionApplication`. The C++ process holds an opaque
  `BridgeConsensusApplication`. Keep individual PBFT, DAG/transaction, FinalChain, vote, pillar, slashing,
  sortition, rewards, and network services private. Expose operations through bounded clients.
- Prefer vertical subsystem cutovers that migrate every production caller, move behavioral tests, and delete the old
  Rust-mode manager facade, constructors, handles, carriers, sidecars, and materialization together. A validated slice
  is bounded by one coherent ownership transition, not by a small diff. Do not preserve an obsolete intermediate
  Rust-mode manager topology merely to keep standalone C++ fixtures usable.
- Logging and observability are not architectural blockers for Rust ownership. Do not keep deterministic consensus
  behavior in C++ merely because the legacy implementation logs at that point. Rust planners may return typed statuses,
  telemetry facts, or executor reports that C++ logs temporarily, and logging can be moved, changed, or dropped in a
  later observability cleanup without affecting the ownership decision.
- Before selecting or implementing a rewrite slice, proactively inspect adjacent Rust crates, bridge APIs, shim-owned
  handles, and existing storage/FinalChain/DAG/transaction/vote coverage for reuse opportunities. Prefer connecting the
  new path to those Rust implementations, even if that makes the slice slightly larger, when it reduces future C++
  ownership and keeps behavior on the path to full Rust replacement.
- Network ingress uses operation-specific application pipelines, not a generic shadow byte arena. Each routed packet
  family should cross once with its canonical payload and compact transport facts, then return typed decisions/effects.
  Preserve canonical bytes, decode late, avoid eager C++ object materialization, and retain payloads only when a concrete
  pipeline cursor or queued effect owns them. Do not add an ingestion-success-only CXX call, long-lived payload-id arena,
  or capacity configuration that has no authoritative downstream consumer.
- Keep distinct packet handling for peer status, transactions, DAG blocks, DAG sync, PBFT votes, PBFT sync,
  and pillar votes. Return explicit effects when one pipeline requests sync, admits an item, orders traffic for a
  peer, or advances another protocol step.
- Consensus business logic should be expressed as deterministic protocol planners, not as async tasks, actors, or
  workflows that own data. A planner receives a consensus event or command plus explicit borrowed state views/facts and
  returns a protocol plan: validation outcome data, ordered state/write intents, follow-up consensus events, and external
  effects. The plan describes the protocol state transition, but the planner must not perform I/O, spawn Tokio work,
  write storage, send network messages, or mutate another pipeline directly. Runtime workers, actors, Tokio tasks, ring
  buffers, and effect executors may schedule and apply plans at the boundary; they should not hide consensus rules inside
  mailbox-local state.
- Hard rule for Rust-enabled paths: never forward, delegate, or rely on inherited behavior from legacy C++ implementations. Any not-yet-ported API must stay explicit in the shim as a documented stub/no-op/throw until Rust implements the required behavior. If fallback is proposed, require explicit task-owner approval first.
- Hard rule: preserve existing test intent while it still represents target behavior. Do not loosen or rewrite tests to
  accommodate Rust rewrite regressions; correct the implementation or routing first. C++ tests may be disabled, removed, or retargeted
  when they block retiring legacy C++ behavior, old object materialization, or shim scaffolding, but only after equivalent
  or stronger Rust module coverage exists for the moved behavior. If parity depends on the CXX bridge, add bridge-level
  Rust coverage or a focused Rust-enabled shim test before dropping the C++ test signal, and document why the old C++ test
  no longer represents target Rust-mode behavior.
- Documentation rule: whenever adding or changing rewrite code, document modules, types, and functions as complete units (purpose, inputs, outputs, invariants, and error or edge behavior), not just isolated lines.
- Rust domain modules define narrow ports for required capabilities.
- Infrastructure modules implement those ports over RocksDB, CXX bridges, or test fakes.
- Runtime/bootstrap code wires concrete implementations together.
- Avoid "everything bag" context structs and broad service locators.
- Keep dependency direction one-way: domain -> ports, infra -> port implementations, runtime -> wiring.
- Rust rewrite code should use clearer names than C++ when legacy names are ambiguous, unclear, overly abbreviated, or
  easy to misread. Preserve C++ compatibility at the shim boundary, but prefer descriptive Rust APIs internally.
- Rust modules should use `anyhow` for fallible APIs unless a narrower error type is explicitly needed at a domain
  boundary. Convert lower-level errors into `anyhow::Result` with useful context instead of leaking incidental backend
  details through domain APIs.

Dispatch guidance:

- Use generics/static dispatch for hot loops.
- Use `Arc<dyn Trait + Send + Sync>` only where runtime flexibility is needed.
- Collapse abstractions only when profiling or code clarity justifies it.

## Rust Type and Codec Policy

Introduce Rust domain types by semantic role, not by mirroring C++ class names.

Recommended module grouping:

- `rustaxa_types::pbft`: PBFT block metadata and future PBFT domain objects.
- `rustaxa_types::final_chain`: final-chain block, receipt, log, bloom, and execution-facing models.
- `rustaxa_types::dag`: DAG block and DAG-related models.
- `rustaxa_types::codec`: RLP and other wire/storage encoders and decoders.

Rules:

- Use `#[repr(transparent)]` newtypes for distinct scalar values such as `PbftPeriod`, `BlockNumber`, `TrxPosition`, `Gas`, and hashes.
- Keep domain fields private when invariants matter; expose validated constructors or `TryFrom`.
- Keep domain models separate from wire/storage representations.
- Avoid `TryFrom<&[u8]> for DomainType` when bytes could mean multiple formats; use codec-specific wrapper inputs.
- Decode bytes only when logic needs typed fields.
- Preserve canonical encoded bytes when repeated hashing or persistence would otherwise require re-encoding.
- Keep CXX bridge transport wrappers plain and separate from core domain models.

Each new domain type should document:

- invariants
- canonical encoding shape
- compatibility obligations at any external boundary
- allocation and throughput impact
- DB, codec, and CXX bridge conversion points
- byte-compatibility and malformed-input tests

## Production application and storage

With `RUSTAXA_ENABLE` enabled, `runNodeCommand` dispatches to `rustaxa-config`. Rust validates the TOML,
genesis and wallets, commits operator file updates and applies requested maintenance. A config command ends
there. For a node command, the C++ App receives public service settings and the node keys needed by its host.
It passes the opaque production startup to `create_production_application` to open the qualified Rust owner.
Only fixture executables link the historical consensus factory. StateAPI recovery and storage conformance retain
that backend. The daemon links a separate production archive.
Preserve the pure-C++ reference configuration for parity and upstream synchronization.

The Rust owner opens the existing primary RocksDB store under `db/` and the concrete store under `state_db/`.
They must have distinct paths. Rust inspects the concrete store using the selected chain identity, claims the
primary store, checks that the concrete observation is still current, recovers pending publication, and restores
the consensus application before exposing its clients. Keep the stores and finalized history together.

- The primary store holds period data, reverse indexes, pending DAG blocks and transactions, PBFT and pillar
  state, protocol configuration, and FinalChain publication data. Keep write ordering, atomic batches,
  idempotency checks, and restart recovery in Rust.
- The concrete store supplies authenticated state at retained finalized roots. Keep historical account, code,
  and storage reads bound to the requested period and root. Report missing or inconsistent evidence through the
  owning API.
- C++ adapts requests and formats results for named clients. A client must not retrieve an internal consensus
  service, storage handle, iterator, or batch and use it to make a protocol decision.

The Rust daemon requires qualified existing state. Its config adapter rejects rebuild, revert, and migration modes.
Fresh bootstrap, migration from an operator store, production-network continuation, performance qualification,
and coordinated activation require separate release evidence. The replay instructions describe the required store
pair and the two-peer restart checks. [EVM cutover validation](doc/evm_cutover_validation.md)

## FinalChain and execution

`rustaxa-execution` owns the production execution port. The scheduler uses it to check proposal transactions,
prepare transitions for scheduled and synced certificates, and publish verified transitions. It also supplies DAG
gas estimation through an operation bound to the application state. PBFT owns certificate and protocol decisions.
The execution owner, EVM, and storage implementations handle execution and durable state changes.

Preserve these constraints when changing execution or publication:

- Keep transaction and native-action order, gas, system transactions, receipts, logs, and state roots reproducible
  at the configured hardfork boundaries. Cover transfers, arbitrary EVM transactions, DPoS, slashing, and rewards
  together when a change affects their order.
- Use canonical bytes for identities and persisted payloads. Preserve the indexed system-transaction payload and
  its hash. Validate execution results and retain enough publication evidence for restart at each durable step.
- Preserve historical DPoS snapshot layouts and reward-graph completeness checks. Graph-dependent operations must
  reject incomplete history. Preserve the ordered corrections for historical same-validator redelegation and the
  original signatures and hashes of slashing proofs. [Signature recovery compatibility](doc/evm_research/signature_recovery_compatibility.md)
- Validate public historical reads against the selected finalized state. Keep public method behavior and error
  handling compatible across the Rust and reference modes.

## Consensus and transport

Rust owns PBFT period, round and step progression, proposal selection, certificate weight, vote admission,
sync intake, DAG and transaction state, reward planning, pillar state, persistence decisions, and recovery.
It chooses network admission, ordering, and egress effects using canonical payloads. Tarcap performs packet
wrapping, physical transmission, lane scheduling, and peer actions. The Rust execution owner holds the wallet VRF
keys and generates and verifies proofs. The process host supplies timers, node digest signing, lifecycle mechanics,
and public event delivery.

Keep cross-service lock ordering explicit. Release native locks across external work and check the matching
operation identity and result before advancing state. Preserve duplicate-report handling, cancellation, and
retry behavior. For network ingress and sync, validate complete bundle shape before admission and retain the
ordering of storage, protocol, and observable effects.

The maintained bridge inventory identifies CXX modules, handles, factories, consumers, and removal conditions.
Use it when changing an adapter or retiring a compatibility path. [Bridge and shim inventory](https://github.com/cryptobauer/rustaxa/blob/49cb9efa49cc7f2357df7387282a219a040b8951/doc/consensus_bridge_shim_audit.md)

## Validation and open work

- [ ] **Move public listeners to Rust.** Migrate JSON-RPC HTTP, JSON-RPC WebSocket, GraphQL HTTP,
  GraphQL WebSocket and Prometheus in separate caller-tested steps. Confirm the GraphQL WebSocket
  contract before enabling a protocol. [Listener work items and acceptance checks](doc/public_listener_plan.md)

Choose evidence by the affected contract. Rust tests can prove a private queue refactor. If that refactor
can change finalized transaction order, also verify the order and resulting state root against independent
replay or the applicable C++ reference. For a private storage layout change, verify that a supported existing
store can be opened or migrated and still serves the expected data after restart.

Use the applicable subsystem and node gates for changes to production routing. Storage changes require the Rust
storage bridge tests. Verify current-head RPC through the running Rust-enabled node and record any missing evidence.
[Rewrite validation strategy](doc/rewrite_validation_strategy.md#choose-evidence-by-contract)

- [x] **Move node configuration to Rust.** The packaged daemon uses Rust-owned TOML and CLI resolution.
  A release restart verified the same qualified stores, genesis, wallets, services and finalized block. [Node configuration milestones](doc/node_configuration_plan.md)
- [ ] **Complete validator P2P recovery and release checks.** Connect missing pillar votes to native
  bundle recovery and retry unresolved bootstrap names after startup. Decide ENR exchange and legacy
  peer-cache import from supported peer and upgrade requirements. Repeat the mixed-peer regressions
  and define the public-network and production socket load checks. Keep tarcap v5/v6, the single
  `RUSTAXA_ENABLE` composition, and the pure-C++ reference. [P2P work items and acceptance checks](NETWORK_IO_PIPELINE_RFC.md#remaining-p2p-work-after-the-local-cutover)
- [x] **Fresh production startup.** Ordinary startup creates both stores from the selected genesis when the storage
  directory is absent or empty. A partial or mismatched pair fails qualification. The release daemon returned the
  reference genesis block and account balance on first start and restart. [Release restart test](tests/py/node_configuration_restart.py)
- **Production rebuild is deferred.** Keep the current rejection of explicit rebuild mode. Retain the native
  fixture and its assertions for markerless-history rejection, timestamped backup of both stores, and creation
  of a fresh pair. The fixture now seeds the pair. Its markerless open reports `PRODUCTION_REQUIRED_STATUS_MISSING`
  and its rebuild request reports `PRODUCTION_EXISTING_STATE_REQUIRED`.
  Track its rebuild assertions separately from fresh-startup acceptance. [Native rebuild fixture](https://github.com/cryptobauer/rustaxa/blob/49cb9efa49cc7f2357df7387282a219a040b8951/tests/rust/consensus/test_concrete_root_rebuild.cpp)

Use the [Rust crate review inventory](doc/rust_crate_review_inventory.md) for the crate-by-crate source review.

Track new consensus work by the affected behavior, named client, or approved ownership change. Follow the [second-pass cleanup backlog](doc/rewrite_cleanup_backlog.md) for active cleanup work and the [first cleanup closeout](doc/rewrite_cleanup_plan.md) for baseline results.

Two Rust build proposals remain open from the storage work. Evaluate link-time optimization and the RocksDB
`bindgen-static` feature against the supported toolchain and build profiles before enabling either.
