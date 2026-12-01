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
| Concrete EVM/StateAPI fixture | Historical StateAPI tests in `rust_consensus_tests` | `ExternalEvmStateOwner` holds one `StateAPI` and serializes execution, queries, pruning, and descriptor access for fixture coverage | Move these assertions to the production execution owner or pure-C++ reference tests before removing the fixture and its host port. |
| Signing | App-owned node-wallet adapter | Node digest-key custody and digest signing | Retain only exact requests/reports; Rust owns selection and sequencing. |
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
| `bridge_lines` | 3881 |
| `shim_lines` | 0 |
| `cxx_functions` | 70 |
| `cxx_callbacks` | 14 |
| `cxx_carriers` | 86 |
| `cxx_handles` | 8 |
| `shim_directories` | 0 |
| `granular_flags` | 0 |
| `partial_service_factories` | 0 |
| `compatibility_constructor_calls` | 0 |
| `non_test_cpp_consumers` | 14 |

The temporary `BridgeIngressPacket` handoff has a net allowance of 135 bridge lines and one opaque handle.
The audited functions retain the payload, report the receive result and DAG ordering fields, and bind the scheduler ID.
The C++ scheduler owns the handle until dispatch or cancellation. The inventory guard counts the full surface
and applies the allowance only to the historical growth check while this handle exists. Remove the allowance
when the scheduler moves to Rust and the CXX handle is deleted.

The release daemon links the production bridge. The Rust execution owner holds the VRF keys and verifies each
proof against the selected public identity. The host signs ordinary digests. It also runs the clock, transport,
and public event callbacks. Public transaction callers supply signed bytes. Rust derives admission policy at the
observed head. Tarcap consumes terminal vote-packet results and executes ordered slashing and transport work.

Named fixture targets use a separate Cargo build and generated headers. Native network and public account tests
open seeded production pairs. The historical fixture still exercises the storage transcript and StateAPI recovery,
including an ambiguous discard and an epoch mismatch. Two reverse calls read the committed descriptor and discard
staged state. StateAPI execution and prune assertions run against the fixture owner. The light plugin continues to
retain concrete state and prune consensus history through the production Rust storage owner.

## CXX Box Factory Inventory

| Factory | Classification | Named client or owner | Delete or narrow when |
| --- | --- | --- | --- |
| `create_consensus_network_api` | Supported boundary | Tarcap transport | Delete when no C++ transport client remains. |
| `retain_ingress_packet` | Supported boundary | Tarcap receive callback via `ConsensusNetworkApi` | Delete when the Rust host lends bytes directly to the Rust packet store. |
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
| `create_consensus_application` | `tests/rust/consensus/historical_application.cpp`, `tests/storage_conformance/storage_conformance_runner.cpp` | Delete when StateAPI and storage fixtures retire. |
| `recover_historical_state` | `tests/rust/consensus/historical_application.cpp` | Delete when historical paired recovery coverage moves. |
| `production_fixture_disk_step` | `tests/rust/production_owner_test.cpp`, `tests/rust/consensus/seeded_application.hpp` | Delete with the offline fixture and restart test. |
| `production_fixture_live_step` | `tests/rust/production_owner_test.cpp` | Delete with the offline App and scheduler test. |

## Rust Bridge Modules

| Module | Surface | Named consumers | Classification | Removal or narrowing condition |
| --- | --- | --- | --- | --- |
| `rust/crates/rustaxa-bridge/src/application_ffi.rs` | Application handle, admin and transaction types | App, historical fixtures, admin and transaction clients | Bootstrap/application boundary | Remove each declaration after its last C++ consumer migrates. |
| `rust/crates/rustaxa-bridge/src/application_host_ffi.rs` | Production scheduler and physical host operations | App-owned consensus process, network adapters, and historical fixtures | External boundary | Delete each declaration with its physical host operation or fixture. |
| `rust/crates/rustaxa-bridge/src/consensus_host_ports.rs` | Plain conversion for exact application host requests/reports | App process, transport, executor, and public-event adapters | External boundary | Keep conversion/error mapping only. |
| `rust/crates/rustaxa-bridge/src/dag_transaction_service.rs` | Application bootstrap and public transaction submission | App, RPC, GraphQL, fixtures | Bootstrap/application boundary | Delete when bootstrap/submission no longer crosses CXX. |
| `rust/crates/rustaxa-bridge/src/ffi.rs` | Query declarations and shared generated header | All C++ bridge clients | External boundary | Delete each declaration with its exact last caller. |
| `rust/crates/rustaxa-bridge/src/historical_fixture.rs` | Historical factory, storage transcript and two StateAPI recovery calls | Storage and StateAPI fixtures | External boundary | Delete as replacement parity tests take over. |
| `rust/crates/rustaxa-bridge/src/network_ffi.rs` | Network handle, packets and transport effects | Network/tarcap and host ingress | External boundary | Remove when transport no longer uses the CXX client. |
| `rust/crates/rustaxa-bridge/src/network.rs` | Canonical packet operations and typed transport effects/reports | Network/tarcap | External boundary | Keep canonical payloads, immutable peer facts, exact effects, and reports only. |
| `rust/crates/rustaxa-bridge/src/production_ffi.rs` | Open qualified state from the consumed startup input | Rust-selected daemon startup and offline fixtures | Bootstrap/application boundary | Remove when the daemon can open the Rust owner directly. |
| `rust/crates/rustaxa-bridge/src/query.rs` | Bounded consensus query DTOs | Public-read clients | Public-client boundary | Delete a DTO with its last formatter; never expose private runtime state. |
| `rust/crates/rustaxa-bridge/src/storage_admin.rs` | Light history pruning | Light plugin and storage tests | External boundary | Keep exact tasks only; never expose storage authority. |

## Exported CXX Opaque Handles

| Handle | Implementing module | Named consumers | Classification | Delete or narrow when |
| --- | --- | --- | --- | --- |
| `BridgeConsensusApplication` | `dag_transaction_service.rs` | App bootstrap/process, network/query clients, RPC/GraphQL submission | Bootstrap/application boundary | Delete when application bootstrap and remaining root tasks no longer cross CXX. |
| `BridgeConsensusNetworkApi` | `network.rs` | `Network` and tarcap handler families | External boundary | Delete when physical transport no longer requires CXX. |
| `BridgeIngressPacket` | `consensus_host_ports/ingress.rs` | Tarcap receive callback and priority scheduler | Temporary transport boundary | Delete when Rust owns the ingress scheduler. Dropping it retires the Rust slot and byte reservation. |
| `BridgeConsensusQueryApi` | `query.rs` | RPC, GraphQL, debug/Test RPC, stats, light plugin | Public-client boundary | Delete when those client formatters move native. |
| `ConsensusProcessPort` | `application_host_ffi.rs` | App-owned consensus process shell | Physical executor | Delete when clocks/wait/stop/join/public observation move native. |
| `ConsensusSignerPort` | `application_host_ffi.rs` | App-owned wallet adapter | Physical executor | Delete when key custody/signing moves native. |
| `ConsensusTransportPort` | `application_host_ffi.rs` | App/tarcap transport adapter | Physical executor | Delete when packet transport moves native. |
| `HistoricalState` | `historical_fixture.rs` | Historical StateAPI recovery fixture | Physical executor | Delete with the descriptor and discard parity fixture. |


## Non-Test C++ Bridge Consumers

| Consumer path | Named client family | Removal condition |
| --- | --- | --- |
| `libraries/core_libs/consensus/include/consensus/consensus_application.hpp` | Application bootstrap/process host | Delete include when no application-root/host handle crosses CXX. |
| `libraries/core_libs/consensus/src/application/consensus_host_ports.cpp` | Application host, digest signing, transport, observer | Delete declarations with their exact physical leaves. |
| `libraries/core_libs/network/graphql/include/graphql/block.hpp` | Public reads | Delete include when GraphQL block formatting moves native. |
| `libraries/core_libs/network/graphql/include/graphql/query.hpp` | Public reads | Delete include when GraphQL query formatting moves native. |
| `libraries/core_libs/network/graphql/include/graphql/transaction.hpp` | Public reads/submission | Delete include when GraphQL transaction formatting/mutation moves native. |
| `libraries/core_libs/network/graphql/include/graphql/types/dag_block.hpp` | Public reads | Delete include when GraphQL DAG formatting moves native. |
| `libraries/core_libs/network/graphql/src/query.cpp` | Public reads | Delete include when GraphQL query assembly moves native. |
| `libraries/core_libs/network/include/network/consensus_query.hpp` | Public reads | Delete include when the C++ query adapter moves native. |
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

- The rustaxa-config host view supplies the Rust daemon settings to App, Network, RPC, and logging. The
  `HostStartup` handle transfers a public view, ordered node keys to the private C++ peer and signing capability, and the consumed `ProductionStartup` to the Rust execution owner. Remove the host
  view and node-key transfer when those consumers can use the native settings and signing
  operations directly. The Rust-only WalletConfig constructor supplies public identities to App.
  Network takes wallet zero from the capability for dev::p2p::Host. Delete the constructor
  when App accepts native identities and the Network hook when P2P accepts a signer.
  The release resolver retains VRF input in Rust through application startup.
- C++ configuration projection lives in `tests/rust/consensus`. The historical StateAPI
  fixture uses the bootstrap projection. The offline parity oracle and C++ node fixtures
  use `selectFixtureConfig`, and fixtures that open a node pass VRF bytes through
  `import_fixture_startup`. The `production_integration_test` feature supplies the borrowed
  key carrier and C++ selection type. Remove each fixture adapter when its last test uses the
  native startup route or has equivalent coverage at its Rust owner.
- App passes the selected RPC and Light options to the active plugins after the production
  snapshot has been taken. Remove the typed host options when Rust owns the plugin services.
  The App logging worker retains the rustaxa-config reload handle and swaps sinks only after
  a complete TOML logging selection succeeds. Remove this adapter when Rust owns the sinks.
- The existing offline fixture disk interface exports the public bootstrap description for
  configuration parity. Remove the description operation when rustaxa-config tests cover the
  supported chain inputs and the live caller verifies the host projection.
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

At the start of the review, the guard counted 4,490 Rust bridge lines, 72 functions exported from Rust, 120 carriers and seven opaque handles.
Its zero shim-line result applies to the consensus shim directory. The network facade alone has 1,192 C++
implementation lines and a 655-line header. The 30 Rust-mode tarcap handler headers and sources add 1,771 lines.
The guard also excludes the rustaxa-config crate and counts direct generated-header consumers only. Track release
exports, test-only exports, reverse C++ calls and handwritten adapter lines on both sides when measuring a change.

| Order | Change | What can be removed | Required evidence |
| --- | --- | --- | --- |
| 1 | Return terminal vote-packet results from Rust. Keep the detailed per-vote decisions in their Rust owner. | Four C++ methods currently reconstruct counts and first-error status. Two also interpret a pillar error string. Replace the PBFT and pillar per-member CXX carriers with packet totals and the ordered slashing work the host must execute. Candidate unused C++ fields include PBFT mark-known and gossip flags and pillar conflict hashes. | Compare single and bundled packets, mixed acceptance and duplicates, first-error precedence, malicious classification, exact egress bytes, ordered slashing, and source-scoped effect acknowledgements. Preserve the lane lock across physical execution. |
| 2 | Move historical clients to explicit test wiring, then retire the historical backend one caller family at a time. | The standalone historical StateAPI owner and its header total 651 C++ lines. Its Rust external-EVM adapter adds 351. These files alone account for 1,002 lines before mixed host methods, carriers and backend branches. Test gating reduces the shipping surface first. Source deletion follows replacement coverage. | Use a seeded qualified pair for network and public-query cases. Preserve StateAPI return bytes, discard/epoch and restart assertions at the owner that implements them. Preserve the storage differential transcript. Build and exercise both release and fixture compositions. |
| 3 | Narrow transaction submission to signed bytes once historical admission policy has a test owner. | C++ currently supplies five policy/head fields for historical submission. Production already derives them under its mutation guard. Remove those fields from public submission and network transaction input, with their C++ setup and Rust conversions. | Verify submission and network ingress at a changing head, fee and chain checks, duplicate handling, slashing submission and transaction observation. |
| 4 | Migrate public read clients by endpoint family. Start with a family whose last C++ formatter can move in the same change. | The query declaration and conversion files total 1,336 Rust lines. Their 33 named query operations serve RPC, GraphQL, stats, plugins and network clients. A migrated endpoint saves a carrier only after the final consumer releases it. | Compare external responses for current and historical blocks, missing data and errors. Exercise shared GraphQL and RPC reads and repeat current-height block, balance and receipt checks after restart. |

## Reduction results

| Measured surface | Before | After |
| --- | ---: | ---: |
| Rust bridge source lines, including fixture code | 4,490 | 3,766 |
| Rust functions exported through CXX, including fixtures | 72 | 72 |
| C++ callbacks declared through CXX, including fixtures | 21 | 14 |
| CXX structs and enums | 120 | 90 |
| Opaque handles, including the historical fixture | 7 | 7 |
| Non-test C++ files that directly include a generated header | 16 | 14 |

Rust owns wallet VRF custody, identity checks and proof generation. The App releases its configuration keys after
opening the signer. The CLI consumes the VRF option and clears its process arguments. The C++ digest signer remains
in use for node signatures. Two-wallet vectors compare all 80 proof bytes and all 64 output bytes with C++.

Tarcap consumes terminal vote results and ordered slashing actions. A duplicate followed by a new vote preserved
the original 193 relay bytes. Transaction submission takes signed bytes and the Rust mutation owner selects the
admission policy at the observed head. The network and account fixtures now exercise a seeded production owner.

RPC uses Rust formatters for pillar responses, PBFT schedules and previous-certificate votes. WebSocket delivery
uses the same PBFT schedule as HTTP. A certificate vote preserves its original signature bytes for the response.
The fixture archive retains five Rust exports and two reverse calls for tests. The daemon links the production archive.

### Remaining ownership boundaries

- Tarcap owns peer sockets, protocol versions, packet sealing, lane locks and effect acknowledgements. Removing
  this part of the network facade requires a transport owner that can perform those operations in order.
- GraphQL resolvers, Ethereum RPC, stats and plugins still consume typed block, transaction and account reads.
  Retire each shared carrier after migrating its last reader. GraphQL field selection and trace errors require
  client-level checks.
- The process host still owns node digest signing, interruptible waits, shutdown and public event dispatch.
  Each reverse call can disappear when its physical operation moves.
- The fixture owner still checks StateAPI recovery and generates the historical storage transcript. Removing
  the fixture requires replacement coverage for exact bytes, failed discard and epoch mismatch.

### Validation results

- The locked workspace run with all features passed 2,325 tests. One test requires a separately copied mainnet
  snapshot and was ignored. The source-size audit, bridge inventory and configured C++ static check passed.
- The C++ reference and Rust signer produced identical proof and output bytes for both wallets. Both supported
  VRF command-line forms opened the qualified database and cleared the key from the running daemon's arguments.
- Two starts of the qualified daemon matched the captured responses for blocks, balances, transactions, receipts,
  pillar blocks, PBFT schedules and previous-certificate votes. All 20 Debug HTTP response bodies matched exactly.
  Eleven WebSocket notifications matched the baseline, including the order of finalized-DAG, full PBFT and hash events.
- The storage bridge passed all four tests and its transcript matched the retained C++ reference. The release symbol
  check excluded the retired VRF callback, historical factory and recovery hooks.
- The offline App, owner and concurrent lifecycle tests passed. All three affected native RPC tests passed.
  The network test verified effect scope and acknowledgements.
- Fourteen of the fifteen native consensus tests passed. The markerless rebuild test still stops at
  `PRODUCTION_PRIMARY_PATH_MISSING` as it did before this work. The rebuild assertions and the separate fresh
  startup work remain in the [rewrite plan](../PLAN.md).
