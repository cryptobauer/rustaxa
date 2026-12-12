# Rustaxa architecture overview

Rustaxa runs two executables. The validator, `rustaxad`, connects to peers, participates in consensus, executes finalized periods, and serves public queries. The bootnode, `rustaxa-bootnode`, is a separate peer discovery service. This overview describes the implemented system. [Validator entry point](../crates/rustaxad/src/main.rs) · [Bootnode entry point](../crates/rustaxa-bootnode/src/main.rs) · [Architecture decisions](GRAVITY.md)

## Validator startup

`rustaxa-config` resolves the chain, paths, wallets, and service settings. The validator binds the selected keys and opens the production application in `rustaxa-execution`. The application opens or restores the primary and concrete state stores. The validator reads the finalized period, starts the configured listeners, and runs the consensus worker with access to signing, peer transport, and commit notifications. [Startup sequence](../crates/rustaxad/src/main.rs) · [Store recovery](../crates/rustaxa-execution/src/production_owner/startup.rs)

```mermaid
flowchart LR
    peers[Peers] <--> net[rustaxa-network]
    net <--> consensus[rustaxa-consensus]
    consensus -->|Certified period| exec[rustaxa-execution]
    exec -->|Publish transition| stores[Primary and concrete state stores]
    clients[RPC clients] --> api[rustaxa-public-api]
    api -->|Query finalized data| exec
```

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

1. The consensus worker processes peer votes. When it selects a PBFT certificate for publication, it passes the certificate and candidate to the production execution owner. [Certificate handling](../crates/rustaxa-consensus/src/consensus_application_runtime/runner/certificates.rs)
2. For a certified period, the execution owner reads from the pinned predecessor and a block-local overlay. Later transactions see earlier settled writes. The owner materializes the transaction checkpoint, applies rewards, and publishes the verified transition with v2 logical transaction evidence. Proposal verification still uses the intermediate identities required by its result digest. A stale selection returns to the scheduler without publishing. [Publication](../crates/rustaxa-execution/src/production_owner.rs) · [Release qualification](evm_cutover_validation.md)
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
ownership of publication, recovers any incomplete publication, then restores
the application. Consensus recovery also reads durable votes and round data
that can be newer than the finalized head.
[Startup](../crates/rustaxa-execution/src/production_owner/startup.rs) ·
[PBFT replay](../crates/rustaxa-consensus/src/pbft/manager/startup_replay.rs) ·
[Recovery checks](evm_cutover_validation.md)
