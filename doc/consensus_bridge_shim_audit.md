# Consensus Bridge and Shim Inventory

This is the mechanically checked live inventory for the consensus rewrite boundaries defined in `PLAN.md`. It records
what exists, its current boundary, its named consumers, and its deletion condition. Implementation history belongs in
git; actionable work belongs in the normal issue/roadmap process.

## Classifications

| Classification | Meaning |
| --- | --- |
| External boundary | A named C++ transport, EVM, RPC, bootstrap, signing, admin, or conformance client remains. |
| Bootstrap/application boundary | The sole opaque application root or a plain configuration conversion used to create it. |
| Public-client boundary | A bounded query or mutation API used by a named client formatter. |
| Physical executor | C++ owns only an OS, cryptographic, transport, or concrete-state operation selected and validated by Rust. |
| Supported boundary | An opaque-handle factory exists only for one of the named external/bootstrap/public/executor clients below. |

Compatibility facades, manager/service locators, mutable object graphs, sidecars, partial-service factories, granular
flags, and shim directories are not supported classifications.

## Supported Rust-Mode C++ Clients

| Client family | Named clients | Retained C++ ownership | Narrowing or deletion condition |
| --- | --- | --- | --- |
| Application bootstrap/process host | `App`, Rust-mode fixtures, and `ConsensusApplication` host ports | Root construction, clocks, interruptible wait/stop, worker joining, and best-effort public event dispatch | Delete a leaf when native infrastructure owns that physical operation; never add manager orchestration or a service locator. |
| Tarcap transport | `Network`, latest/v5 packet handlers, and `TaraxaCapability` | Immutable peer/socket facts, packet sealing, physical send/disconnect, known-cache mutation, and lane scheduling | Retain only operation-shaped canonical ingress/egress and exact transport reports. |
| Concrete EVM/StateAPI fixture | Historical application fixtures in `rust_consensus_tests` and `network_test` | `ExternalEvmStateOwner` holds one `StateAPI` and serializes execution, queries, pruning, and descriptor access for fixture coverage | Move these assertions to the production execution owner or pure-C++ reference tests before removing the fixture and its host port. |
| Signing | App-owned node-wallet adapter | Secret-key custody, digest signing, and VRF proof execution | Retain only exact requests/reports; Rust owns selection and sequencing. |
| Public submission | RPC and GraphQL mutation adapters | Protocol formatting, error-text mapping, and best-effort event delivery | Keep one operation-shaped application-root submission; no caller-supplied consensus/account facts. |
| Public reads | RPC, GraphQL, debug/Test RPC, stats, and light plugin | Client formatting and bounded response assembly | Keep bounded DTO reads; never expose private services, locks, queues, cursors, or mutable objects. |
| Admin/conformance | Light-history pruning and storage differential fixtures | Named root operation invocation and transcript formatting | Keep only exact admin tasks and the versioned historical-fixture transcript; never expose storage handles/batches. |
| Pure-C++ reference | All-Rust-disabled `cpp-reference` composition | Complete untouched legacy behavior | Retain while upstream synchronization requires the pure-C++ parity gate. |

## Checked Surface Budgets

The bridge inventory guard recomputes these values and rejects count or exact-set drift. Bridge lines count Rust source
under `rustaxa-bridge`; shim lines count consensus shim C/C++ source; non-test consumers are exact repository paths that
include a generated bridge header.

| Metric | Exact budget |
| --- | ---: |
| `bridge_lines` | 4242 |
| `shim_lines` | 0 |
| `cxx_functions` | 72 |
| `cxx_callbacks` | 20 |
| `cxx_carriers` | 112 |
| `cxx_handles` | 7 |
| `shim_directories` | 0 |
| `granular_flags` | 0 |
| `partial_service_factories` | 0 |
| `compatibility_constructor_calls` | 0 |
| `non_test_cpp_consumers` | 16 |

The production App opens `ProductionApplication` and uses its Rust execution owner for state queries, tracing,
finalization, and recovery. The App scheduler borrows the process, signing, and transport ports. Historical
fixtures create `ExternalEvmStateOwner` and bind a host port for StateAPI coverage. The light plugin uses the
production Rust storage owner for consensus history pruning. Rust light nodes retain concrete state. When
concrete-state pruning is requested, the plugin reports that it is unavailable and continues startup. The
historical StateAPI prune call remains for the staged-execution and poisoned-owner tests in
`tests/rust/consensus/test_external_evm_port.cpp`.

StateAPI epochs cross the existing leaf operations as plain scalars; discard
borrows marker bytes without a new carrier or owned clone. Native execution
acceptance owns epoch and committed-descriptor validation, while the bridge keeps
the result-count check required before its positional conversion. Finalized-period
RLP assembly belongs to the native types codec, and certificate bytes/weights are
moved together without cloning. This keeps the epoch integration below the prior
bridge-line budget with unchanged carrier/function/handle counts. System-fact
request identity is validated by the native owner before planning, which also
binds pillar/address/gas policy; the bridge carries StateAPI observations and
transport failure only.

## CXX Box Factory Inventory

| Factory | Classification | Named client or owner | Delete or narrow when |
| --- | --- | --- | --- |
| `create_consensus_network_api` | Supported boundary | Tarcap transport | Delete when no C++ transport client remains. |
| `create_consensus_query_api` | Supported boundary | RPC, GraphQL, debug/Test RPC, stats, light plugin | Delete when public formatting no longer crosses CXX. |
| `create_consensus_application` | Supported boundary | Historical Rust-mode fixtures and the storage conformance runner | Delete after their parity tests use the production owner or the pure C++ reference. |
| `create_production_application` | Supported boundary | `App` production bootstrap and its offline tests | Keep while the C++ entry point opens the qualified Rust application. |

## Partial-Service Factory Inventory

| CXX factory | Compatibility constructor client path | Exact calls | Delete when |
| --- | --- | ---: | --- |

## Test-Only CXX Export Allowlist

| Export | Named test client | Removal condition |
| --- | --- | --- |
| `consensus_application_run_storage_conformance_v1` | `tests/storage_conformance/storage_conformance_runner.cpp`, `tests/rust/storage/test_storage.cpp` | Delete when the differential no longer requires the historical-fixture transcript. |
| `production_fixture_disk_step` | `tests/rust/production_owner_test.cpp` | Delete with the offline fixture and restart test. |
| `production_fixture_live_step` | `tests/rust/production_owner_test.cpp` | Delete with the offline App and scheduler test. |

## Rust Bridge Modules

| Module | Surface | Named consumers | Classification | Removal or narrowing condition |
| --- | --- | --- | --- | --- |
| `rust/crates/rustaxa-bridge/src/application_ffi.rs` | Application handle, historical factory, and admin and transaction types | App, historical fixtures, admin and transaction clients | Bootstrap/application boundary | Remove each declaration after its last C++ consumer migrates. |
| `rust/crates/rustaxa-bridge/src/application_host_ffi.rs` | Production scheduler, physical host operations, and historical StateAPI operations | App-owned consensus process, network adapters, and historical fixtures | External boundary | Delete each declaration with its physical host operation or fixture. |
| `rust/crates/rustaxa-bridge/src/consensus_host_ports.rs` | Plain conversion for exact application host requests/reports | App process, transport, executor, and public-event adapters | External boundary | Keep conversion/error mapping only. |
| `rust/crates/rustaxa-bridge/src/dag_transaction_service.rs` | Application bootstrap and public transaction submission | App, RPC, GraphQL, fixtures | Bootstrap/application boundary | Delete when bootstrap/submission no longer crosses CXX. |
| `rust/crates/rustaxa-bridge/src/ffi.rs` | Query declarations and shared generated header | All C++ bridge clients | External boundary | Delete each declaration with its exact last caller. |
| `rust/crates/rustaxa-bridge/src/network_ffi.rs` | Network handle, packets and transport effects | Network/tarcap and host ingress | External boundary | Remove when transport no longer uses the CXX client. |
| `rust/crates/rustaxa-bridge/src/network.rs` | Canonical packet operations and typed transport effects/reports | Network/tarcap | External boundary | Keep canonical payloads, immutable peer facts, exact effects, and reports only. |
| `rust/crates/rustaxa-bridge/src/production_ffi.rs` | Closed qualified application construction | Qualified native factory and offline runtime fixtures | Bootstrap/application boundary | Merge with the application root after complete node adoption; retain no service locator or caller-supplied state facts. |
| `rust/crates/rustaxa-bridge/src/query.rs` | Bounded consensus query DTOs | Public-read clients | Public-client boundary | Delete a DTO with its last formatter; never expose private runtime state. |
| `rust/crates/rustaxa-bridge/src/storage_admin.rs` | Light prune and conformance root tasks | Light plugin and conformance fixtures | External boundary | Keep exact tasks only; never expose storage authority. |

## Exported CXX Opaque Handles

| Handle | Implementing module | Named consumers | Classification | Delete or narrow when |
| --- | --- | --- | --- | --- |
| `BridgeConsensusApplication` | `dag_transaction_service.rs` | App bootstrap/process, network/query clients, RPC/GraphQL submission | Bootstrap/application boundary | Delete when application bootstrap and remaining root tasks no longer cross CXX. |
| `BridgeConsensusNetworkApi` | `network.rs` | `Network` and tarcap handler families | External boundary | Delete when physical transport no longer requires CXX. |
| `BridgeConsensusQueryApi` | `query.rs` | RPC, GraphQL, debug/Test RPC, stats, light plugin | Public-client boundary | Delete when those client formatters move native. |
| `ConsensusProcessPort` | `application_host_ffi.rs` | App-owned consensus process shell | Physical executor | Delete when clocks/wait/stop/join/public observation move native. |
| `ConsensusSignerPort` | `application_host_ffi.rs` | App-owned wallet adapter | Physical executor | Delete when key custody/signing moves native. |
| `ConsensusTransportPort` | `application_host_ffi.rs` | App/tarcap transport adapter | Physical executor | Delete when packet transport moves native. |
| `ExternalEvmPort` | `application_host_ffi.rs` | Historical application and network fixtures backed by `ExternalEvmStateOwner` | Physical executor | Delete with the historical fixture composition after its parity coverage moves. |


## Non-Test C++ Bridge Consumers

| Consumer path | Named client family | Removal condition |
| --- | --- | --- |
| `libraries/core_libs/consensus/include/consensus/consensus_application.hpp` | Application bootstrap/process host | Delete include when no application-root/host handle crosses CXX. |
| `libraries/core_libs/consensus/include/consensus/external_evm_state_owner.hpp` | Concrete EVM/StateAPI | Delete include when concrete state execution moves native. |
| `libraries/core_libs/consensus/src/application/consensus_host_ports.cpp` | Application host, signing, transport, EVM, observer | Delete declarations with their exact physical leaves. |
| `libraries/core_libs/network/graphql/include/graphql/block.hpp` | Public reads | Delete include when GraphQL block formatting moves native. |
| `libraries/core_libs/network/graphql/include/graphql/query.hpp` | Public reads | Delete include when GraphQL query formatting moves native. |
| `libraries/core_libs/network/graphql/include/graphql/transaction.hpp` | Public reads/submission | Delete include when GraphQL transaction formatting/mutation moves native. |
| `libraries/core_libs/network/graphql/include/graphql/types/dag_block.hpp` | Public reads | Delete include when GraphQL DAG formatting moves native. |
| `libraries/core_libs/network/graphql/src/query.cpp` | Public reads | Delete include when GraphQL query assembly moves native. |
| `libraries/core_libs/network/include/network/consensus_query.hpp` | Public reads | Delete include when the C++ query adapter moves native. |
| `libraries/core_libs/network/include/network/ws_server.hpp` | Public submission/observation | Delete include when WebSocket mutation/event formatting moves native. |
| `libraries/core_libs/network/rpc/Debug.cpp` | Public reads/debug trace | Delete include when debug formatting/tracing moves native. |
| `libraries/core_libs/network/rpc/Taraxa.cpp` | Public reads | Delete include when Taraxa RPC formatting moves native. |
| `libraries/core_libs/network/rpc/Test.cpp` | Public reads/submission | Delete include when Test RPC formatting/mutation moves native. |
| `libraries/core_libs/network/rpc/eth/Eth.h` | Public reads/submission | Delete include when Ethereum RPC formatting/mutation moves native. |
| `libraries/core_libs/network/src/consensus_network_api.cpp` | Tarcap transport | Delete include when physical transport no longer crosses CXX. |
| `libraries/plugin/rpc/src/rpc.cpp` | Public reads/submission | Delete include when RPC plugin wiring moves native. |


## Consensus Shim Directories

| Shim directory | Current role | Named consumers | Classification | Removal or narrowing condition |
| --- | --- | --- | --- | --- |

## Guarded Exceptions

- `consensus_application_run_storage_conformance_v1` is test-only while differential storage conformance requires the
  versioned historical-fixture transcript.
- The upstream-owned StateAPI declaration/implementation contains exact concrete-root marker, projection, commit,
  discard, descriptor, query, trace, and prune operations guarded by `RUSTAXA_ENABLE`. They are physical leaves and may
  not grow into a CXX handle, facade, session, or publication authority.
- The upstream-owned App startup selects the production Rust factory under `RUSTAXA_ENABLE`. That factory requires an
  existing qualified database pair and rejects rebuild options before it opens the database.
- Upstream-owned AppBase, RPC, GraphQL, network/tarcap, light-plugin, and test-util sites may contain only master-
  `RUSTAXA_ENABLE` routing to application/query clients or source-selected Rust handlers. Their legacy branches remain
  the pure-C++ implementation.
- Pure-C++ implementations/tests are not Rust-mode bridge consumers.

## Closeout Checks

```bash
scripts/rewrite_bridge_inventory_guard.sh --self-test
scripts/rewrite_bridge_inventory_guard.sh
scripts/rewrite_storage_boundary_guard.sh
! rg --files libraries/core_libs/consensus/shims
! rg -n 'consensus_network_queue_' rust libraries tests
! rg -n 'BridgeStorage' rust/crates/rustaxa-consensus
git diff --check
```

Every live handle, module, factory, shim directory, and non-test consumer must appear exactly once in the applicable
table. Delete its row in the same change that deletes the surface.

## Reduction review at `14468cd6d`

The guard counts 4,490 Rust bridge lines, 72 functions exported from Rust, 120 carriers and seven opaque handles.
Its zero shim-line result applies to the consensus shim directory. The network facade alone has 1,192 C++
implementation lines and a 655-line header. The 30 Rust-mode tarcap handler headers and sources add 1,771 lines.
The guard also excludes the native-config crate and counts direct generated-header consumers only. Track release
exports, test-only exports, reverse C++ calls and handwritten adapter lines on both sides when measuring a change.

| Order | Change | What can be removed | Required evidence |
| --- | --- | --- | --- |
| 1 | Return terminal vote-packet results from Rust. Keep the detailed per-vote decisions in their Rust owner. | Four C++ methods currently reconstruct counts and first-error status. Two also interpret a pillar error string. Replace the PBFT and pillar per-member CXX carriers with packet totals and the ordered slashing work the host must execute. Candidate unused C++ fields include PBFT mark-known and gossip flags and pillar conflict hashes. | Compare single and bundled packets, mixed acceptance and duplicates, first-error precedence, malicious classification, exact egress bytes, ordered slashing, and source-scoped effect acknowledgements. Preserve the lane lock across physical execution. |
| 2 | Move historical clients to explicit test wiring, then retire the historical backend one caller family at a time. | The standalone historical StateAPI owner and its header total 651 C++ lines. Its Rust external-EVM adapter adds 351. These files alone account for 1,002 lines before mixed host methods, carriers and backend branches. Test gating reduces the shipping surface first. Source deletion follows replacement coverage. | Use a seeded qualified pair for network and public-query cases. Preserve StateAPI return bytes, discard/epoch and restart assertions at the owner that implements them. Preserve the storage differential transcript. Build and exercise both release and fixture compositions. |
| 3 | Narrow transaction submission to signed bytes once historical admission policy has a test owner. | C++ currently supplies five policy/head fields for historical submission. Production already derives them under its mutation guard. Remove those fields from public submission and network transaction input, with their C++ setup and Rust conversions. | Verify submission and network ingress at a changing head, fee and chain checks, duplicate handling, slashing submission and transaction observation. |
| 4 | Migrate public read clients by endpoint family. Start with a family whose last C++ formatter can move in the same change. | The query declaration and conversion files total 1,336 Rust lines. Their 33 named query operations serve RPC, GraphQL, stats, plugins and network clients. A migrated endpoint saves a carrier only after the final consumer releases it. | Compare external responses for current and historical blocks, missing data and errors. Exercise shared GraphQL and RPC reads and repeat current-height block, balance and receipt checks after restart. |

For the first slice, compare the four adjacent [vote facade methods](../libraries/core_libs/network/src/consensus_network_api.cpp)
with the [Rust member conversions](../rust/crates/rustaxa-bridge/src/network/votes.rs). The single-vote handler can
advance peer height and relay the original signed packet. The bundle handler relays the bytes selected by Rust.
Preserve both behaviors. Peer snapshots, socket sends, disconnects, cache updates and executor acknowledgements still
have C++ owners. A broader transport reduction requires migrating those owners or keeping a narrow physical executor.

The [historical factory](../libraries/core_libs/consensus/src/application/consensus_application.cpp) opens StateAPI.
The [production factory](../libraries/app/src/production_consensus_application.cpp) opens the qualified Rust owner.
Native network tests, the external-EVM tests, and the storage conformance runner still need historical construction
or its bridge. The production integration fixture already has feature-gated exports. Fresh production startup and
operator rebuild are separate roadmap decisions. Neither is a prerequisite for using a seeded production pair in tests.

The production process still supplies interruptible wait/stop, wallet signing and VRF proofs, and tarcap transport.
Remove these reverse calls as their physical owners move. Preserve independent query and network client lifetimes.
For each slice, compare release and test surfaces and lower the inventory budget after verifying the last caller.
