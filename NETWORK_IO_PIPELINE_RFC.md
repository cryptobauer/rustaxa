# RFC: Network I/O Pipeline

## Status and purpose

Draft for the Rustaxa validator. Store the encoded packet once at ingress, pass a handle between stages,
and open the payload when a decision needs its contents. A packet from a closed session should be
discarded without decoding a transaction or examining a vote. A packet from a live session still needs
the checks for its packet family. Queue admission alone says nothing about protocol validity.

The node already routes transaction packets to a native Rust owner. The arena and ingress worker on
this branch are a separate experiment. This proposal preserves tarcap versions, encodings, peer-visible
outcomes, and the single Rust production composition. Stage boundaries below describe decisions. Several
decisions can run in one function on one thread.

## Implementation order

1. Build the Rust packet pipeline behind the existing C++ P2P host. Start with transaction ingress
   and verify admission, cleanup, and two-node propagation. Migrate the remaining tarcap packet
   families incrementally. Retire each superseded C++ handler and queue route after parity checks.
2. Once the pipeline handles the validator's tarcap traffic through the existing host, use that
   tested session and packet interface to implement the Rust P2P host. Replay the pipeline tests
   against the new host so that transport changes have a known reference.

## Current paths

**Production.** For a transaction packet, the tarcap handler takes the encoded RLP bytes and supplies
the transport lane, peer ID, and packet ID to the consensus network API. The Rust production network
client hands the request to its owner. The caller uses the admission report and the existing transport
executor. For example, the handler treats malformed, oversized, and rejected transaction outcomes as
malicious-peer errors. Use this path as the reference for the first migration.
[Tarcap caller](libraries/core_libs/network/src/tarcap/packets_handlers/rust/transaction_packet_handler.cpp)
and [Rust network client](rust/crates/rustaxa-execution/src/production_owner/network.rs).

**Prototype.** `Network::ingest` accepts an assembled packet, reserves a slot, inserts the packet, and
publishes its `SlotId` to a bounded queue. A full queue triggers removal of the new slot. Small
payloads live inline in the packet. Larger payloads use `Bytes`. The handle identifies the arena,
slot index, and generation. The worker borrows the packet to get the sender and looks up the node ID.
It does not compare session IDs, dispatch the packet, or remove the slot on success. Its test explicitly
checks that the slot can still be borrowed afterward.
[Producer](rust/crates/rustaxa-network/src/network.rs),
[packet layout](rust/crates/rustaxa-network/src/packet.rs),
[event](rust/crates/rustaxa-network/src/events.rs), and
[worker and tests](rust/crates/rustaxa-network/src/ingress.rs).

## Proposed path for one packet

| Step | Data needed | Decision and ownership |
| --- | --- | --- |
| Receive | Transport session, negotiated capability version, packet type, encoded length | Apply existing framing, size and handshake rules before retaining work. Allow initial status traffic in the pending-peer state. Take ownership of the accepted byte buffer or copy it once if the transport callback lends it. |
| Publish | Owned bytes and source metadata | Reserve slot and byte capacity. Store the payload. Publish a descriptor with the handle, node and session IDs, capability version, packet type, encoded length, and source packet ID. Carry receive time if queue timing needs it. Transfer cleanup responsibility only after enqueue succeeds. |
| Check the source | Descriptor and current peer state | Before opening the slot, compare the exact session with the active session and check the current malicious-peer and readiness decisions for this packet type. Drop obsolete work. A reconnect by the same node must not revive old work or receive its penalty. |
| Validate and route | Descriptor, then encoded bytes | Use capability version and packet type to select the consumer. Borrow or take the payload when the consumer first needs bytes. Preserve canonical bytes for hashing or forwarding. Let the family-specific Rust owner decode fields, validate protocol rules, and decide admission. |
| Apply the result | Typed report, effects, and source identity | Execute ordered transport effects through the existing adapter. Check that a session-scoped effect still targets the intended connection. Release packet storage when the last consumer that needs the bytes finishes. |

Peer identity and the arena generation protect different things. If peer A reconnects while a packet
waits, its handle can still identify valid bytes from the *old* connection. If a slot has been reused,
the session can still be live while the handle is stale. Both checks are necessary. Keep mutable peer
facts in the peer registry and use the descriptor for immutable facts about receipt.
[Peer registry](rust/crates/rustaxa-network/src/peers.rs) and [slot lifecycle](rust/crates/rustaxa-arena/src/arena.rs).

## Changes needed before node integration

1. **Make cleanup part of the handoff.** Give one stage responsibility for releasing each accepted
   packet until the next stage accepts it. Cover rejection, a failed downstream enqueue, decode errors,
   normal completion, and shutdown with queued work. A copied slot ID grants lookup access but cannot
   count outstanding consumers. Start with one consumer per handoff. Define shared ownership before
   allowing multiple asynchronous readers.
2. **Make slot retirement and byte release reliable.** In the prototype, `Arena::remove` drops its
   successful temporary mutex guard before the final state check and generation update. It marks the
   slot free while retaining the old value until replacement. Keep validation and retirement under
   exclusive access and release the stored payload as part of retirement. Exercise concurrent borrow,
   removal, and reuse. Account for any buffer retained by a downstream owner.
3. **Bound memory and work separately.** A fixed number of slots limits packet count. Large external
   buffers also need a retained-byte limit. Specify what happens when a per-peer or global limit is
   reached and how control traffic can progress. Record queue pressure separately from malformed input.
   A failed bounded arena scan reports that reservation failed on this attempt.
4. **Preserve ordering where it matters.** Identify the producer and consumer for each queue, and
   preserve handshake ordering, existing packet priorities, and the order of effects required by the
   native owner. The current ring supports one producer and one consumer. Multiple transport threads
   would need explicit serialization or separate lanes. Select a topology after measuring the caller.
   [rtrb queue contract](https://docs.rs/rtrb/0.3.4/rtrb/).
5. **Measure the benefit of the pool.** Compare the arena descriptor with a bounded queue carrying
   metadata and an owned `Bytes` value. Both can defer decode. Shared slices can keep a larger backing
   allocation alive. Measure retained bytes, copies at the transport boundary, arena borrows, queue
   wait, and throughput with small packets, large bundles, and bursts. Use these results to select the
   inline threshold, byte limits, and queue sizes. [Bytes storage and sharing](https://docs.rs/bytes/1.11.1/bytes/struct.Bytes.html).

## First integration and acceptance checks

Use a transaction packet as the proposed first case. It has a production consumer, a report, and a
peer-visible result. Feed the proposed path the same canonical bytes and source facts as the current
caller on equivalent starting state. Compare admission, transaction visibility, transport effects,
and their order. Run each path against a separate fixture so that the first submission cannot affect
the second. Keep the experiment outside production routing until the caller consumes the result.

| Test input or event | Required observation |
| --- | --- |
| Valid transaction packet from a ready session | The native owner receives the expected bytes and lane once. Admission and peer sync match the reference. |
| Disconnect and reconnect while queued | Old work ends before payload access. The replacement session stays connected. |
| Peer marked malicious while queued | The worker drops the queued packet before domain decode and releases its storage. |
| Malformed, oversized, or domain-rejected packet | The same processing boundary rejects the input with the same peer-visible outcome as the supported path. |
| Queue saturation, downstream failure, or shutdown | Each accepted slot is transferred or retired once. Retained bytes return to baseline after outstanding work completes. |
| Slot reused before a stale handle arrives | Lookup rejects the stale handle and preserves the current occupant. |

Use Rust unit tests for slot and session invariants. Use the supported caller for packet parity and
a Rust-enabled two-node transaction propagation test for the first cutover. Extend coverage one
family at a time. Keep failed inputs and their capability versions for replay.
[Validation strategy](doc/rewrite_validation_strategy.md) and [network integration tests](tests/network_test.cpp).

## Replace the C++ P2P host

Include P2P in the Rust networking rewrite. Migrate it as a separate transport component inside the
node. The long-term goal is to retire the production C++ host, tarcap handlers, queues, and transport
adapters as their last callers move. Node RPC, GraphQL, and subscription delivery have separate
consumers and can migrate independently. Keep the pure-C++ reference available for interoperability tests.

The natural boundary is a **negotiated tarcap session**. The host owns discovery, node identity,
sockets, RLPx handshake and framing, capability negotiation, and physical send and disconnect.
It emits session-open, packet, and session-close events. A packet carries the session identity,
negotiated version, capability-relative message ID, and owned encoded payload. The pipeline decides
tarcap readiness and admission and calls the Rust domain owner. Outbound work names the intended
session. The host checks that session before it sends. Pool handles stay local to the pipeline.
This lets a fixed-peer transport test run without consensus and a pipeline test run without sockets.
Both components can use the same Rust process.

**Feasibility.** Rust implementations exist for encrypted devp2p streams and UDP discovery.
Evaluate these components independently. Taraxa puts a chain ID in discovery pings and checks it on
receipt. The C++ host also selects the highest mutually supported capability version and assigns
message offsets. A successful encrypted connection alone proves neither discovery compatibility nor
correct tarcap routing. Library selection depends on mixed-peer results and the cost of maintaining
Taraxa-specific behavior. [Taraxa discovery](libraries/aleth/libp2p/NodeTable.cpp),
[capability negotiation](libraries/aleth/libp2p/Host.cpp),
[Reth encrypted stream](https://reth.rs/docs/reth_ecies/stream/struct.ECIESStream.html),
and [Reth discovery](https://reth.rs/docs/reth_discv4/index.html).

| Migration step | Evidence needed before retiring C++ |
| --- | --- |
| Fixed-peer sessions | Dial and accept a reference C++ peer using known endpoints. Verify node identity, negotiation of each supported tarcap version, message offsets, and a status exchange in both directions. Exercise disconnect and reconnect. This isolates session compatibility from discovery. |
| Discovery and bootnode | Exchange discovery traffic with a C++ bootnode in both implementation directions. Verify same-chain discovery, different-chain rejection, advertised endpoints, and peer state across restart. The standalone bootnode drives discovery with an empty capability list, so it can migrate independently of transaction ingress. |
| Validator integration | Send a transaction through a mixed Rust/C++ pair and verify peer visibility. Exercise sync, gossip, session replacement, and shutdown. Check configured boot, trusted and required peers, peer limits, NAT behavior, and node identity across restart before replacing the validator host. |
| C++ retirement | For each migrated packet family, remove its production handler and queue route once its Rust caller passes parity. Check the daemon and bootnode link dependencies after both switch. Retire the old host dependency and temporary adapters from production when no consumer needs them. Track remaining RPC and subscription callers separately. |

Begin the P2P phase with the fixed-peer interoperability test. Once the Rust host can exchange a
status packet with a reference peer, use the accepted pipeline cases to check transport integration.
[Validator host construction](libraries/core_libs/network/src/network.cpp),
[bootnode](programs/taraxa-bootnode/main.cpp), and [existing P2P tests](tests/p2p_test.cpp).

## Wider scope and open decisions

The inventory below describes the longer-term scope. DAG, PBFT, pillar, and sync packets each need
their own ordering and validation contract. RPC and GraphQL can consume read-only network snapshots.
WebSocket subscribers can consume owned notifications after the packet slot is released. These
consumers do not require a common queue or a common payload representation.

Before selecting a production design, establish where the transport can transfer buffer ownership,
which packet families need independent scheduling, and whether any consumer must retain bytes after
returning its report. The existing native application owns protocol decisions. Any additional C++
boundary needs a named caller and a removal condition.
[Rewrite plan](PLAN.md) and [bridge inventory](doc/consensus_bridge_shim_audit.md).

## Network I/O Inventory

The pipeline should account for these current in/out cases.

### Inbound Transport Events

- peer connected;
- peer disconnected;
- initial status packet received;
- standard status packet received;
- transaction packet received;
- DAG block packet received;
- DAG sync request or response received;
- PBFT sync request or response received;
- PBFT vote packet received;
- PBFT votes bundle received;
- request for next votes bundle received;
- PBFT blocks bundle received;
- pillar vote received;
- pillar votes bundle received;
- request for pillar votes bundle received;
- packet rejected before domain dispatch due to transport, queue, handshake, or DDOS policy.

### Outbound Transport Commands

- send status to one peer;
- broadcast status to peers;
- gossip transactions;
- gossip DAG block with transactions;
- gossip PBFT vote with optional block;
- gossip PBFT votes bundle;
- gossip pillar vote;
- send sync request to one peer;
- send sync response to one peer;
- request pending DAG blocks;
- request PBFT next votes at period and round;
- request pillar block votes bundle;
- disconnect peer;
- mark peer malicious;
- update peer-known object cache;
- update peer chain, DAG, round, sync, and light-node metadata.

### Read and Notification Outputs

- network status snapshots for RPC and GraphQL;
- peer count, node count, queue pressure, sync status, and max-chain peer views;
- subscription notifications for heads, logs, DAG blocks, transactions, finalized DAG blocks, executed PBFT blocks, and
  pillar blocks.
