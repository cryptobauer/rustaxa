# Rustaxa network review

The review covers all 24 paths tracked under `rust/crates/rustaxa-network` at `bc60eea23`. The crate owns authenticated TCP transport, ingress scheduling and signed UDP discovery. The execution worker owns status admission, peer blacklisting and consensus dispatch. The bootnode uses discovery without starting a TCP host.

## Production paths

The daemon converts operator settings to socket limits, discovery seeds and pressure limits. After a TCP handshake, `SocketHost` publishes the peer identity, session ID and negotiated tarcap version. The execution worker sends initial status and marks the session ready after validation. For a transaction packet, the reader verifies the frame, reassembles its RLP envelope and moves the payload into the bounded transaction store. The scheduler assigns an ID and selects an eligible packet by priority. The worker checks the exact session and sync state before it borrows the bytes. The existing loopback test sends a transaction, reconnects the same identity and checks that the saved packet releases its slot without delivery to the replacement. [Daemon settings](../rust/crates/rustaxad/src/services/network.rs) · [Worker event loop](../rust/crates/rustaxa-execution/src/production_owner/socket_host.rs) · [Packet dispatch](../rust/crates/rustaxa-execution/src/production_owner/socket_host/packets.rs) · [Host test](../rust/crates/rustaxa-network/src/host/tests.rs)

The bootnode passes its persistent key and chain seeds to `Discovery`, then polls its UDP socket. The daemon uses the same discovery API. Its worker loads cached routes as candidates and dials proven endpoints. A signed pong must match the node, source address and pending challenge before the route appears in the peer iterator. A bonded peer can request up to 16 nearest peers. [Bootnode startup](../rust/crates/rustaxa-bootnode/src/main.rs) · [Validator discovery](../rust/crates/rustaxa-execution/src/production_owner/socket_host/discovery_io.rs)

## Coverage

| Paths relative to the crate | Caller and checked result | Disposition |
| --- | --- | --- |
| `Cargo.toml`, `src/lib.rs` | Daemon, bootnode and test harness use the public discovery, transport, packet and host modules. The legacy dial feature serves the interoperability harness. Example-only dependencies are development dependencies. | Retain |
| `examples/packet_queue_compare.rs`, `examples/tarcap_peer.rs` | Queue comparison moves equivalent payloads through a bounded ring. Aleth harness checks peer identity, negotiated version, fragment count and echoed bytes. | Retain |
| `src/discovery.rs`, `src/discovery/receive.rs`, `src/discovery/codec.rs`, `src/discovery/tests.rs` | Both UDP consumers use bounded records, timed probes, signed datagrams, nearest-peer replies and endpoint proof checks. | N01 |
| `src/discovery/persistence.rs`, `src/discovery/seeds.rs` | Daemon cache has size, chain and identity checks, a temporary file, rename and directory sync. Both consumers reserve configured seed slots while the background resolver retries DNS. | Retain |
| `src/events.rs`, `src/packet.rs` | Ingress captures source facts and charges bytes. Dispatch or drop retires the slot. The DAG order reader extracts level and signature for scheduling. | N04 |
| `src/host.rs`, `src/host/bind.rs`, `src/host/tests.rs` | Execution receives open, packet and close events for the exact connection. Loopback tests cover control progress, stale sessions, queue release and socket closure. | N02, N03 |
| `src/host/pressure.rs`, `src/host/queue.rs`, `src/host/shutdown.rs` | Session readers apply queue and processing limits. Nine bounded packet stores feed three priority queues. The stop handle closes registered sockets before worker joins. | Retain |
| `src/peers.rs` | The socket host needs active generations. Standalone registry callers can read long-lived peer records after disconnect. | N02, N04, N05 |
| `src/transport.rs`, `src/transport/framing.rs`, `src/transport/handshake.rs`, `src/transport/socket.rs`, `src/transport/tests.rs` | Host workers negotiate tarcap, verify frame lengths and MACs, enforce packet deadlines, and transfer owned payloads. Session halves close both directions on I/O failure. Tests cover auth timeout, frame limits, compression, fragment boundaries and concurrent closure. | Retain |

## Findings and decisions

- **N01. Fix IPv6 discovery reply sizing.** The C++ reference and original Rust code budgeted 90 bytes per neighbour. A record with an IPv6 address and two full-width ports can need 91 bytes with its RLP prefix and public key. Thirteen such records exceed the 1,280-byte datagram limit. The codec now splits ordered results by the IPv4 or IPv6 record bound and retains the 13-record cap. Sixteen IPv6 records split into 12 and four. An IPv4 batch still fits 13. The regression encodes, measures and decodes signed replies for IPv4, mixed and IPv6 lists with maximum-width ports and expiry. It compares the full ordered result. [Reference calculation](https://github.com/cryptobauer/rustaxa/blob/49cb9efa49cc7f2357df7387282a219a040b8951/libraries/aleth/libp2p/NodeTable.cpp#L553) · [Codec](../rust/crates/rustaxa-network/src/discovery/codec.rs) · [Discovery tests](../rust/crates/rustaxa-network/src/discovery/tests.rs)
- **N02. Fix socket peer record lifetime.** Each new authenticated identity added a permanent map entry to the host's private registry. The host needed only its active session. The execution worker checks its own blacklist on open. The host now creates a session-owned record and shares the generation and admission logic with the public registry. The reconnect test checks the closed host peer has no registry history. The public registry test checks its record remains available after disconnect. [Registry](../rust/crates/rustaxa-network/src/peers.rs) · [Host lifecycle](../rust/crates/rustaxa-network/src/host.rs)
- **N03. Reuse the local node ID.** Discovery calls `SocketHost::dial` for each candidate. The self-dial check derived the same public key each time it reached that check. Bind now derives the local identity once and keeps it for the host lifetime. A loopback test checks the host rejects its own identity. No elapsed-time claim was measured. [Bind](../rust/crates/rustaxa-network/src/host/bind.rs) · [Dial](../rust/crates/rustaxa-network/src/host.rs)
- **N04. Update two deprecated atomic calls.** The pinned Rust 1.100 compiler deprecated the method used for packet byte reservations and unique session IDs. Use its replacement, `try_update`, with the existing checked arithmetic and memory order. [Packet reservations](../rust/crates/rustaxa-network/src/events.rs) · [Session IDs](../rust/crates/rustaxa-network/src/peers.rs)
- **N05. Correct the malicious-peer diagnostic.** The display text for `MaliciousPeer` reported an unknown peer. The typed error now reports the reason the known peer was refused. The registry test checks the diagnostic. [Peer errors](../rust/crates/rustaxa-network/src/peers.rs)

## Validation

| Check | Result |
| --- | --- |
| `cargo test --locked -p rustaxa-network --all-targets --all-features` | 38 tests passed. Both examples compiled. |
| `cargo clippy --locked -p rustaxa-network --all-targets --all-features --no-deps -- -D warnings` | Passed. The vendored ECIES dependency emits five deprecation warnings. |
| `cargo test --locked -p rustaxa-execution production_owner::socket_host` | Three execution worker tests passed. |

The network command output and exit statuses are in `/home/devbox/artifacts/rustaxa-cleanup/crate-reviews-0d6341c1a/network/`. The execution caller log is in `network-final-callers.log` in its parent directory. The signed UDP reply check uses the Rust codec. A live C++ peer exchange was outside these checks.
