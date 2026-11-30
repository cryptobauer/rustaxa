# RFC: Network I/O Pipeline

## Status and purpose

Draft for the Rustaxa validator. Store the encoded packet once at ingress, pass a handle between stages,
and open the payload when a decision needs its contents. A packet from a closed session should be
discarded without decoding a transaction or examining a vote. A packet from a live session still needs
the checks for its packet family. Queue admission alone says nothing about protocol validity.

The current pipeline stores inbound tarcap payloads in Rust. The C++ host still owns the socket and
session, and the C++ priority queue still schedules packet handles. Native Rust owners make protocol
decisions. This proposal preserves tarcap versions, encodings, peer-visible outcomes, and the single
Rust production composition.

## Implementation order

1. Build the Rust packet pipeline behind the existing C++ P2P host. Start with transaction ingress
   and verify admission, cleanup, and two-node propagation. Migrate the remaining tarcap packet
   families incrementally. Retire each superseded C++ handler and queue route after parity checks.
2. Replace the production P2P stack with the Reth-based Rust host, direct Rust ingress, and direct
   Rust egress described below. Replay the pipeline tests against the pure-C++ reference and the new
   host.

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

## Replace the production P2P stack

Use Reth as the Rust networking foundation. The production path runs from the Rust socket through
RLPx, the Rust session registry and packet scheduler, and the existing native Rust handler. The
Rust application sends typed effects to a Rust executor and the Rust session writes the frames.
Packet bytes, handles, scheduling, sends, and disconnects stay in Rust. The network CXX interface serves node construction, lifecycle, and public queries. Keep the
pure-C++ build as the interoperability reference.

The boundary between transport and the packet pipeline is a negotiated tarcap session. The
host emits session open, packet, and session close events. A packet carries owned encoded
bytes, the peer and session identities, the negotiated version, and the capability-relative
message ID. The scheduler assigns the source packet ID. It checks session identity and readiness
before dispatch, including the initial status path. It preserves the current priority and ordering
rules and bounds queued slots and retained bytes. The effect executor checks the target session
again before any session-scoped effect. Pool handles stay in the pipeline.

### Milestones and acceptance

| Milestone | Deliverable and acceptance |
| --- | --- |
| **1. Put the Reth transport in the workspace** | Pin the selected Reth revision and record the source and maintenance plan for the compatibility patch. The v1.8.3 loopback prototype passed both connection directions on tarcap v5 and v6, including 500-byte compression and 15 MiB fragmentation boundaries. Reproduce those tests in the workspace. Preserve Reth's EIP-8 dial path and support legacy auth and ack for Aleth-initiated sessions. Preserve the authenticated frame metadata used by Taraxa's LZ4 and reassembly. Check identity, offsets, bidirectional status, reconnect, and bounded framing in the workspace harness. |
| **2. Prove the first production path in both directions** | Connect Rust sessions directly to the existing Rust packet pipeline and native transaction owner. Implement the Rust scheduler and Rust effect delivery needed by this slice. On equivalent clean fixtures, send the same signed transaction from a C++ reference peer to the Rust validator, compare admission and ordered effects, and verify peer visibility through an actual Rust socket send. Check a rejected packet and a subsequent valid packet. Verify that ingress and egress emit zero C++ packet callbacks for this path. |
| **3. Complete validator ingress and egress** | Move every registered v5 and v6 family and all outbound producers onto the Rust scheduler, session registry, and effect executor. Preserve status readiness, stale-session rejection, transaction and DAG ordering, PBFT sync barriers, vote relay, acknowledgments, and send-dependent effects. Use the live registration tables and the old scheduler as the inventory. Verify mixed-peer v5 and v6 gossip and sync, Rust-to-Rust operation, backpressure, reconnect, and shutdown with queued work. |
| **4. Migrate discovery and the bootnode** | Use Reth discovery components where their codec and peer management APIs fit. Implement Taraxa's signed ping with the chain ID and keep the existing cross-chain rejection. Verify discovery between Rust and C++ in both directions, advertised endpoints, boot and trusted peers, peer limits, and persisted identity across restart. Run the Rust bootnode against a C++ validator and the Rust validator against a C++ bootnode. |
| **5. Switch production and retire the C++ path** | Ship the complete Rust host under the existing Rust production composition. Remove superseded CXX packet APIs, C++ ingress hooks, scheduler and transport adapters from the Rust-enabled path. Verify daemon and bootnode dependencies, bridge inventory, zero C++ packet callbacks, and the pure-C++ reference build. Run the affected Rust, mixed-peer, and node integration suites. |

The prototype proved encrypted transport and byte equality through the C++ echo peer. Milestone 2
adds native admission and transport effects as the acceptance criteria for the first real caller.
[Validator host construction](libraries/core_libs/network/src/network.cpp),
[bootnode](programs/taraxa-bootnode/main.cpp), [P2P tests](tests/p2p_test.cpp),
and [Taraxa discovery codec](libraries/aleth/libp2p/NodeTable.h).

### Lean-squad execution

Use the **lean-squad** skill. One integration lead owns the serial production cutover and accepts
each milestone. The lead delegates independent, bounded work to subagents with fresh context
(`fork_turns="none"` where available). Check agent capacity and actual model routing before
delegation. Give each agent the base revision, owned paths, contract, exclusions, exact checks,
and the consumer of its result.

- A `rust-engineer` with GPT-6.2-Sol owns the Reth patch and Rust transport harness for the lead.
- A `code-mapper` with GPT-6.2-Sol maps the current scheduling rules and outbound callers. A
  `cpp-pro` with GPT-6.2-Sol owns the independent C++ reference harness and parity fixtures.
- After the first transaction proof, assign independent discovery and remaining packet-family
  work to Rust implementers with disjoint files. The lead integrates each result.
- A `reviewer` with GPT-6.2-Astra independently reviews handshake and framing compatibility,
  session replacement, buffer lifetime, and ordered effects before the corresponding cutover.
  Give the reviewer the revision, expected behavior, diff, and focused test results.

Use the smallest real-caller test first, then expand validation for the affected contracts.
Save commands, output, exit status, and failed inputs in the persistent
`/home/devbox/artifacts/rustaxa-network/` task directory. At each milestone record the accepted
result, revision, changed paths, review status, open blockers, and next command.

## Remaining P2P work after the local cutover

At `81f75647c`, the local mixed-peer matrix passed 48 byte-identical exchanges over eight sessions.
The task record also covers native socket sends, two Rust peers reaching the same finalized PBFT
hash, mixed discovery, and restart from a Rust peer cache. Use
`/home/devbox/artifacts/rustaxa-network/reth-pipeline-9478158/checkpoint.md` as the baseline.
Keep new commands, exit statuses, logs, revisions, and failed inputs under the same task directory
in a separate run directory. Record the review status, remaining gaps, and next command.

1. **Recover missing pillar votes during finalization.** The native period-data builder checks
   the vote threshold and can return `PBFT_APPLICATION_FINALIZATION_PILLAR_VOTES`. The Rust
   socket host already exposes `request_pillar_votes`, selects an eligible peer through the
   egress planner, and routes bundle replies to native admission. Trace the missing-votes result
   through the running validator and connect it to this route. Keep the threshold and block-hash
   checks. Start a validator one bundle short, observe the requested vote period and pillar hash
   on a real peer socket, and withhold the reply long enough to verify that finalization waits.
   Send an insufficient reply and then valid votes. Verify admission and finalization of the
   expected block exactly once. Trigger the request through consensus in this test.
   [Period-data builder](rust/crates/rustaxa-consensus/src/pbft/application_finalization/period_data.rs)
   · [Rust host request](rust/crates/rustaxa-execution/src/production_owner/socket_host/queries.rs)
   · [C++ reference trigger](libraries/core_libs/consensus/src/pillar_chain/pillar_chain_manager.cpp)

2. **Retry bootstrap DNS after startup.** Both the validator and standalone bootnode discard
   unresolved seed names during startup. Retain the configured name, node ID, port, and trust
   setting. Retry at a bounded rate without blocking packet handling, and stop retries on shutdown.
   Start the production validator with an empty cache and a single seed whose name initially
   fails to resolve. Change the resolver answer while the same process runs. Observe a fresh UDP
   proof and a same-chain peer session. Keep a wrong-chain control. Exercise late resolution in
   the standalone bootnode through its UDP discovery interface as well.
   [Validator seed construction](rust/crates/rustaxa-bridge/src/production_ffi.rs)
   · [Bootnode seed resolution](rust/crates/rustaxa-bootnode/src/seeds.rs)

3. **Decide two compatibility requirements separately before implementation.**
   - **Ethereum Node Records (ENR).** EIP-868 defines record exchange as a discovery v4
     extension. Aleth handles ENR requests after endpoint proof. The saved mixed discovery
     matrix passed same-chain lookup in both directions without Rust ENR exchange. Identify
     supported client versions and the discovery operations each needs. Record which operations
     succeed without ENR and any reproducible failing exchange. If required, scope the request
     and response directions, record validation, and Taraxa chain checks for the affected peers.
     [EIP-868](https://eips.ethereum.org/EIPS/eip-868) · [Aleth NodeTable](libraries/aleth/libp2p/NodeTable.cpp)

     **Decision.** Defer ENR exchange in the Rust validator and bootnode. After UDP endpoint
     proof, the C++ reference answers an incoming ENR request with a signed node record.
     Rust ignores the request. The source review found no outgoing ENR request in the Taraxa
     validator or bootnode. The mixed UDP checks passed bootstrap and lookup in both directions.
     A direct probe confirmed the response difference. Historical use by operator tools is
     unverified. Reopen this decision when a named supported peer or operator tool needs the
     signed record for a documented operation. Record the client version, operation, and
     reference and Rust results. See the ENR wire evidence in the task record under
     `remaining-p2p-81f75647/enr/decision.md`.
   - **Legacy peer cache.** The Rust validator reads a sibling cache with a `.rust` suffix.
     Rust checks chain and local identity and requires fresh endpoint proof. The Aleth cache
     lacks a chain ID. Establish whether supported in-place upgrades promise reconnection
     from learned routes with configured seeds offline. Use a cache written by a reference node
     and the same validator identity. Record recovery with a reachable seed and with only the
     legacy cache available. If import is required, keep the legacy file intact, treat entries
     as untrusted candidates, and verify same-chain proof before use. Record the decision,
     evidence, affected versions, and any unresolved release-owner question for each item.
     [Rust peer cache](rust/crates/rustaxa-network/src/discovery/persistence.rs)

4. **Repeat local regressions and specify release checks.** Run the focused validator tests
   first. Repeat Rust/C++ tarcap v5 and v6 in both connection directions, compression,
   fragmentation, reconnect, and rejection followed by valid traffic. Check Rust/Rust consensus,
   same-chain discovery, cross-chain rejection, pure-C++ operation, and zero C++ packet callbacks
   in Rust production. Use the saved `m5-wire-final`, `m5-app-single-host`, and
   `m5-pure-final-focused` commands as starting points. Record the actual binaries and revisions.
   Define two pending release checks with a workload, duration, pass criteria, and evidence owner.
   For public-network interoperability, name the target network and supported peer versions,
   and check bootstrap, session negotiation, sync progress, and recovery after reconnect.
   For load, exercise the production socket path with concurrent peers, bursts, and a slow peer.
   Measure throughput, tail latency, peak retained bytes, control traffic progress, and shutdown
   cleanup against recorded limits or an agreed baseline. The existing single-thread queue
   benchmark supplies no production socket measurements.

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
