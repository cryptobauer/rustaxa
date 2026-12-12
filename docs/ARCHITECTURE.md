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

The socket reader authenticates its session and passes owned packet bytes to
the arena. Ingress wakes the scheduler when a priority lane becomes nonempty.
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

1. The consensus worker processes peer votes. It can reuse a local proposal execution proof for a soft vote and a soft vote proof for a cert vote. Each reuse requires the same block, period and round. It rechecks the proof before signing and before admitting the vote. [Vote checks](../crates/rustaxa-consensus/src/consensus_application_runtime/state_votes.rs) When it selects a PBFT certificate for publication, it passes the certificate and candidate to the production execution owner. [Certificate handling](../crates/rustaxa-consensus/src/consensus_application_runtime/runner/certificates.rs)
2. The execution owner prepares the period against the selected state, executes it, and publishes the verified transition. A stale selection returns to the scheduler without publishing. The primary store and concrete state store together supply the finalized history and execution state used on restart. [Publication](../crates/rustaxa-execution/src/production_owner.rs) · [Release qualification](evm_cutover_validation.md)
3. The validator forwards commit observations to its services. Public RPC clients can query the finalized height or retrieve a transaction receipt. [Service wiring](../crates/rustaxad/src/services.rs) · [RPC methods](RPC.md)
