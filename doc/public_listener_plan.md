# Replace the public listeners with Rust

Source baseline: `main` at `a992185ae`. The RPC plugin constructs the JSON-RPC and GraphQL endpoints.
App constructs the Prometheus exposer independently of the RPC plugin. Keep the configured addresses,
separate optional ports, plugin and method gates, and single `RUSTAXA_ENABLE` composition. Keep the
pure-C++ build available for interoperability. The integration lead owns daemon wiring and shared
build files throughout. [Plugin startup](https://github.com/cryptobauer/rustaxa/blob/49cb9efa49cc7f2357df7387282a219a040b8951/libraries/plugin/rpc/src/rpc.cpp) · [App](https://github.com/cryptobauer/rustaxa/blob/49cb9efa49cc7f2357df7387282a219a040b8951/libraries/app/src/app.cpp)

Start each item by saving a wire transcript from the existing production daemon. Use the same
request and equivalent seeded chain, wallet, options, and height on the Rust candidate. Compare
status, public headers, decoded values, errors and state changes. Record expected differences in
volatile values such as timestamps. A listener is complete when Rust owns the socket, dispatch,
response formatting and delivery through the daemon. Use existing native query, submission and
committed-event owners. Track shared C++ consumers until the last one moves.
[Bridge inventory](https://github.com/cryptobauer/rustaxa/blob/49cb9efa49cc7f2357df7387282a219a040b8951/doc/consensus_bridge_shim_audit.md) · [Service configuration checks](../tests/py/node_configuration_services.py)

### 1. JSON-RPC over HTTP

- Start with the same `eth_blockNumber` POST on baseline and candidate. Follow it with an unknown
  method and another valid call. Compare the result, ID, error code and message, HTTP status,
  content type, CORS and connection behavior. Check OPTIONS and an unsupported verb.
- Inventory the methods registered by the daemon, including Test and Debug gates. Move dispatch
  and method families to Rust in tested batches. Cover batches, notifications, malformed input,
  current and historical reads, missing data, filter state and traces. Submit the same signed
  transaction on separate fixtures and check hash, admission, duplicate handling and receipt.
  Check current block and balance again after restart. Keep the dispatcher reusable by WebSocket.
  [HTTP processor](https://github.com/cryptobauer/rustaxa/blob/49cb9efa49cc7f2357df7387282a219a040b8951/libraries/core_libs/network/rpc/jsonrpc_http_processor.cpp) ·
  [RPC contracts](RPC.md) · [RPC tests](https://github.com/cryptobauer/rustaxa/blob/49cb9efa49cc7f2357df7387282a219a040b8951/tests/rpc_test.cpp) · [Ethereum client tests](../tests/py/tests/test_ethereum_jsonrpc.py)

### 2. JSON-RPC over WebSocket

- Run an ordinary call and a batch over an upgraded socket with HTTP RPC disabled. Reuse the
  native dispatcher. Compare upgrade, compression negotiation (the C++ window is limited to 14),
  frame delivery, malformed input, disconnect and same-port restart.
- Exercise the seven subscription types: heads, pending transactions, DAG blocks, finalized DAG
  blocks, PBFT blocks, pillar data and logs. Compare subscription IDs, full/hash options, filters,
  event order and unsubscribe results for the same committed events. Use two clients to check
  isolation and a slow or disconnected subscriber to check bounded delivery and cleanup. Keep
  polling filters working with WS disabled. Preserve HTTP and WS request metric observations.
  [WS transport](https://github.com/cryptobauer/rustaxa/blob/49cb9efa49cc7f2357df7387282a219a040b8951/libraries/core_libs/network/src/ws_server.cpp) ·
  [RPC WS sessions](https://github.com/cryptobauer/rustaxa/blob/49cb9efa49cc7f2357df7387282a219a040b8951/libraries/core_libs/network/rpc/jsonrpc_ws_server.cpp)

### 3. GraphQL over HTTP

- Start with `{ chainID }` on the configured GraphQL port. Compare a raw `application/graphql`
  request and its JSON equivalent. Check named operations, variables, field selection, aliases,
  nulls, schema introspection, and the HTTP 200 error envelope on invalid input.
- Map the schema and scalar encodings to the actual resolvers. Test block, account, transaction,
  DAG, sync and log reads, including historical and missing data. Send the same signed transaction
  through `sendRawTransaction` and verify the resulting state independently through JSON-RPC.
  Compare schema and public responses before retiring the C++ processor from production.
  [Schema](https://github.com/cryptobauer/rustaxa/blob/49cb9efa49cc7f2357df7387282a219a040b8951/libraries/core_libs/network/graphql/schema/schema.taraxa.graphql) ·
  [HTTP processor](https://github.com/cryptobauer/rustaxa/blob/49cb9efa49cc7f2357df7387282a219a040b8951/libraries/core_libs/network/graphql/src/http_processor.cpp)

### 4. GraphQL over WebSocket

- Configure only the GraphQL WS port and capture both TCP connect and a time-bounded WebSocket
  upgrade on the baseline daemon. The shared constructor binds and listens. The plugin leaves
  `graphql_ws_->run()` commented out, and the session processor returns the string
  `"unimplemented"`. A successful TCP connect alone cannot establish subscription support.
  [Plugin startup](https://github.com/cryptobauer/rustaxa/blob/49cb9efa49cc7f2357df7387282a219a040b8951/libraries/plugin/rpc/src/rpc.cpp) · [Session](https://github.com/cryptobauer/rustaxa/blob/49cb9efa49cc7f2357df7387282a219a040b8951/libraries/core_libs/network/graphql/src/ws_server.cpp)
- Defer a working GraphQL WebSocket service until a client needs it. The Rust daemon
  preserves the configured TCP listener and baseline handshake behavior. GraphQL over HTTP
  continues to serve the public schema.
- If a client needs GraphQL over WebSocket, first agree on the client, subprotocol, supported
  operations, and subscription event fields. Use the same schema and native data owners for
  operations shared with HTTP. Test initialization, a real operation, event delivery,
  cancellation, errors, disconnect cleanup, and restart with that client.
  [Protocol specification](https://github.com/enisdenjo/graphql-ws/blob/master/PROTOCOL.md)

### 5. Prometheus scrape endpoint and collectors

- With the RPC plugin disabled, scrape `GET /metrics` on a metrics-enabled daemon. Compare HTTP
  content type and parsed families, HELP/TYPE metadata, names, labels and units. Compare network,
  transaction queue, gas price and PBFT gauges at a known state. Trigger finalization and verify
  block number, transaction count and timestamp after the configured polling interval.
- Enable RPC, send known requests over HTTP and WS, then compare request-duration histogram
  labels (method, IP and connection), bucket boundaries, counts and microsecond units. Check
  count deltas and bucket consistency for variable timings. Account for metrics from listeners
  migrated in earlier items when selecting how to transfer collection to Rust.
- Make polling cancellable. The current C++ thread loops indefinitely and the destructor joins
  it. Check clean shutdown during polling and during a scrape, immediate port reuse, and absence
  of the listener when disabled. [Metrics service](https://github.com/cryptobauer/rustaxa/blob/49cb9efa49cc7f2357df7387282a219a040b8951/libraries/metrics/src/metrics_service.cpp) ·
  [RPC histogram](https://github.com/cryptobauer/rustaxa/blob/49cb9efa49cc7f2357df7387282a219a040b8951/libraries/metrics/include/metrics/jsonrpc_metrics.hpp) ·
  [Prometheus exposition formats](https://prometheus.io/docs/instrumenting/exposition_formats/)

### Integration and handoff

Use a persistent feature worktree and a unique run directory under
`/home/devbox/artifacts/rustaxa-network/`. Record base and candidate revisions, fixture,
commands, logs, exit statuses and failed inputs. For each listener run the first socket comparison,
then its endpoint matrix, enable/disable combinations, port conflict, shutdown and same-port
restart. Reuse the daemon service and restart fixtures, the affected RPC tests, and the
repository's fast Rust and bridge checks. Build both compositions. Inspect production build inputs
and symbols for retired C++ listeners and check the pure-C++ caller. Update the bridge inventory
when the last consumer leaves. Keep local commits independently buildable. Record accepted
behavior, unverified cases, review, blockers and the next command after each batch.
