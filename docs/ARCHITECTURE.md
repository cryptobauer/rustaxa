# Rustaxa architecture overview

Rustaxa runs two executables. The validator, `rustaxad`, connects to peers, participates in consensus, executes finalized periods, and serves public queries. The bootnode, `rustaxa-bootnode`, is a separate peer discovery service. This overview describes the implemented system. [Validator entry point](../crates/rustaxad/src/main.rs) · [Bootnode entry point](../crates/rustaxa-bootnode/src/main.rs) · [Architecture decisions](GRAVITY.md)

## Crate contracts

### Process and client boundaries

| Crate | Responsibility and handoff |
| --- | --- |
| [rustaxad](../crates/rustaxad/src/main.rs) | Binds signing keys to wallet identities, opens the application and starts services. The worker forwards commit events. The supervisor joins it before the final service shutdown. |
| [rustaxa-config](../crates/rustaxa-config/src/lib.rs) | Resolves arguments, genesis, wallets and operator files. A utility or configuration command can finish here. Node startup returns public settings and single-use key and configuration inputs. Execution checks the stores. |
| [rustaxa-public-api](../crates/rustaxa-public-api/src/lib.rs) | Owns public listeners, protocol errors, filters, subscriptions, metrics and dashboard responses. It delegates chain reads and signed submissions to application clients. JSON-RPC supports WebSocket messages. The GraphQL WebSocket port only listens for TCP connections. |
| [rustaxa-bootnode](../crates/rustaxa-bootnode/src/main.rs) | Loads a persistent identity and seed peers and runs UDP discovery through the network crate. It needs no validator stores or consensus worker. |
| [rustaxa-blackbox](../crates/rustaxa-blackbox/tests/validator.rs) | Runs a separately built validator in isolated Linux tests. Checks CLI, network, RPC and restart behavior through the process boundary. The release tests require explicit selection. |

### Protocol and data boundaries

| Crate | Responsibility and handoff |
| --- | --- |
| [rustaxa-network](../crates/rustaxa-network/src/lib.rs) | Handles discovery, authenticated sessions, framing and bounded ingress. The execution socket host schedules packets and sends effects. Consensus decides which protocol messages to admit. |
| [rustaxa-arena](../crates/rustaxa-arena/src/arena.rs) | Holds values in fixed slots. Queues pass handles with an arena ID, index and generation. A bounded reservation attempt can fail even if a free slot exists elsewhere. |
| [rustaxa-consensus](../crates/rustaxa-consensus/src/lib.rs) | Applies transaction, DAG, PBFT, pillar and FinalChain rules. Restores live services over primary storage and selects work for execution. Checks certificate evidence and the predecessor again at publication. |
| [rustaxa-pbft-voting](../crates/rustaxa-pbft-voting/src/lib.rs) | Builds and checks vote payloads and calculates vote weight from supplied stake and proof inputs. Consensus supplies chain context, records replay markers and counts votes toward a quorum. |
| [rustaxa-vdf](../crates/rustaxa-vdf/src/lib.rs) | Generates and verifies VRF and VDF proofs and computes sortition results. Callers select the protocol inputs and decide how the result affects admission. |
| [rustaxa-execution](../crates/rustaxa-execution/src/lib.rs) | Binds consensus, EVM and storage into the production application. Runs ordered transactions, coordinates rewards and publication, recovers interrupted work and provides clients to the host. |
| [rustaxa-evm](../crates/rustaxa-evm/src/lib.rs) | Executes transactions, calls and traces against a supplied state view and protocol profile. Returns execution outcomes and journaled changes. The caller decides when to persist state. |
| [rustaxa-storage](../crates/rustaxa-storage/src/lib.rs) | Owns RocksDB keys, record layouts, state readers, write batches and recovery records. Provides the operations that the application uses to coordinate the two stores. |
| [rustaxa-types](../crates/rustaxa-types/src/lib.rs) | Defines shared values, checked conversions and codecs for signed, hashed and stored data. A decoded value still needs the caller's protocol checks against chain state. |

The [parser fuzz targets](../tests/fuzz/README.md) form a separate Cargo workspace. They exercise the shared codecs. The [vendored ECIES crate](../vendor/reth-ecies/UPSTREAM.md) supplies handshake and frame encryption to the network transport.

## Validator startup

`rustaxa-config` resolves the chain, paths, wallets, and service settings. The validator binds the selected keys and opens the production application in `rustaxa-execution`. If both store paths are absent, the application initializes the pair at genesis. If only one exists, startup fails. If both exist, the application checks and restores them. The validator reads the finalized period, starts the configured listeners, and runs the consensus worker with access to signing, peer transport, and commit notifications. [Startup sequence](../crates/rustaxad/src/main.rs) · [Store recovery](../crates/rustaxa-execution/src/production_owner/startup.rs)

```mermaid
flowchart LR
    peers[Peers] <--> net[rustaxa-network]
    net <--> host[Execution socket host]
    host <-->|Packets and effects| consensus[rustaxa-consensus]
    consensus -->|Certified period| exec[Production execution owner]
    exec <-->|Transaction and result| evm[rustaxa-evm]
    exec -->|Coordinate publication| stores[rustaxa-storage]
    consensus -->|Read and write protocol records| stores
    clients[RPC clients] --> api[rustaxa-public-api]
    api -->|Queries and signed submissions| exec
```

## Consensus and execution

The [consensus application](../crates/rustaxa-consensus/src/consensus_application.rs) shares storage across PBFT, DAG, transaction and FinalChain services. The [runtime](../crates/rustaxa-consensus/src/consensus_application_runtime.rs) schedules work and matches host reports to requests by generation and sequence. Generation zero identifies operations outside the blocking run. Publication requires a separate check against the current application owner.

The [execution port](../crates/rustaxa-consensus/src/consensus_application_runtime/ports.rs) separates proposal checks from publication. A proposal check can execute transactions without publishing them. For both local certificates and periods received during sync, the [execution owner](../crates/rustaxa-execution/src/production_owner.rs) prepares a transition against a specific predecessor. The [publication code](../crates/rustaxa-consensus/src/consensus_application/production_application/certified_publication/publish.rs) checks the owner, evidence and state identity before writing. A stale selection returns control to the scheduler. If execution rejects a synced candidate, the runner checks that the same candidate still heads the queue before clearing it and reporting the peer.

[Consensus queries](../crates/rustaxa-consensus/src/consensus_query_api.rs) distinguish stored records from live service snapshots. For example, a storage-only client can read a stored block header. Only a client with a live DAG service can report the current vertex count. Public services use the execution application's query client and format the results for each protocol. During transition preparation, other threads can read the finalized height directly from the stored metadata under the application's read scope. Preparation waits for these reads to finish before releasing the scope. Publication still requires exclusive access.

## Peer packet delivery

For authenticated peer connections, the transport requests TCP_NODELAY so small votes and DAG messages can leave promptly. The socket reader passes owned packet bytes to the arena.
Ingress wakes the scheduler when a priority lane becomes nonempty.
The idle timeout also lets the scheduler check periodic work. The scheduler
checks the exact session before it dispatches the packet. Consensus and storage handle admission, then the socket host writes
the native effects and reports their results. [Ingress and scheduler](../crates/rustaxa-execution/src/production_owner/socket_host/scheduler.rs) · [Effect delivery](../crates/rustaxa-execution/src/production_owner/socket_host/effects.rs)

The socket host can move a large PBFT sync response to a separate writer for
that session. It retains a bounded number of responses and bytes. During a
deferred response, the host can send relay effects to idle peers and retain
a bounded FIFO for the busy peer. The host acknowledges sends after the
socket write returns. Required sends and resource limits can still make the
scheduler wait for the session. [Deferred sync responses](../crates/rustaxa-execution/src/production_owner/socket_host/deferred_sync.rs)

## One finalized period

1. The consensus worker processes peer votes. It can reuse a local proposal execution proof for a matching soft vote and a soft vote proof for one matching cert or non-null next vote. It checks the block, period and round, then revalidates the proof before signing and before admitting the vote. [Vote checks](../crates/rustaxa-consensus/src/consensus_application_runtime/state_votes.rs) When it selects a PBFT certificate for publication, it passes the certificate and candidate to the production execution owner. [Certificate handling](../crates/rustaxa-consensus/src/consensus_application_runtime/runner/certificates.rs)
2. For a certified period, the execution owner reads from the pinned predecessor and a block-local overlay. Later transactions see earlier settled writes. The owner materializes the transaction checkpoint, applies rewards, and publishes the verified transition with v2 logical transaction evidence. Proposal verification still uses the intermediate identities required by its result digest. [Publication](../crates/rustaxa-execution/src/production_owner.rs) · [Release qualification](RELEASE_QUALIFICATION.md)
3. The validator forwards commit observations to its services. Public RPC clients can query the finalized height or retrieve a transaction receipt. [Service wiring](../crates/rustaxad/src/services.rs) · [RPC methods](RPC.md)

## Storage and recovery

The validator uses two RocksDB stores. For a fresh node, it creates
`db` and `state_db` under the configured database directory.
Keep the pair together for backup and recovery.

- The **primary store** (`db`) holds period data, consensus records, transaction locations,
  FinalChain headers, receipts and indexes. Peer sync reads consecutive encoded
  periods. A lookup for one finalized regular transaction reads its period and
  position from the index, then extracts the transaction from the period row.
  [Period reads](../crates/rustaxa-storage/src/period.rs) ·
  [Transaction reads](../crates/rustaxa-storage/src/transaction.rs) ·
  [FinalChain publication](../crates/rustaxa-storage/src/final_chain/publication.rs)
- The **concrete state store** (`state_db`) supplies execution state for a specific period
  and root. Historical account and storage queries depend on the availability
  of the corresponding state. [State reader](../crates/rustaxa-storage/src/concrete_state/reader.rs)

A write batch is atomic within one store. The execution owner coordinates
publication across both stores. On restart it checks the store pair, takes
ownership of publication, checks for an incomplete publication and attempts recovery before it restores
the application. Consensus recovery also reads durable votes and round data
that can be newer than the finalized head.
[Startup](../crates/rustaxa-execution/src/production_owner/startup.rs) ·
[PBFT replay](../crates/rustaxa-consensus/src/pbft/manager/startup_replay.rs) ·
[Recovery checks](RELEASE_QUALIFICATION.md)
