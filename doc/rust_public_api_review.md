# Rustaxa public API review

The baseline is `06cc36022`. The review covers all 59 tracked paths in `rust/crates/rustaxa-public-api`. The validator starts these services after it opens the production application. HTTP and WebSocket requests use the same JSON-RPC dispatcher. Receipt queries and GraphQL transaction fields use the same receipt decoder. [Validator wiring](../rust/crates/rustaxad/src/services.rs)

| Paths under the crate | Caller and result |
| --- | --- |
| `Cargo.toml`, `src/lib.rs`, `src/network_status.rs` | Service entry points and network observations for the validator. |
| `src/http.rs`, `src/http/**`, `src/rpc_http.rs`, `src/rpc_service.rs` | Listener startup, HTTP replies, request logs, and RPC service lifetime. |
| `src/websocket.rs`, `src/websocket/**`, `src/graphql_ws.rs` | WebSocket upgrades, subscription delivery, and shutdown. |
| `src/graphql.rs`, `src/graphql/**`, `src/graphql_service.rs` | Schema construction, operation selection, resolvers, errors, and HTTP service lifetime. |
| `src/metrics.rs`, `src/metrics/**`, `src/metrics_service.rs` | Request histograms and Prometheus scrapes. |
| `src/rpc.rs`, `src/rpc/{request,methods,tests}.rs` | Request normalization, method dispatch, error mapping, and ordered batch replies. |
| `src/rpc/{account,calls,diagnostics}.rs` and their subdirectories | Account queries, transaction simulation and submission, and diagnostic methods. |
| `src/receipt.rs`, `src/rpc/{block,filters,taraxa}.rs` and their subdirectories | Stored receipt decoding, block and log responses, and Taraxa wire methods. |

## Findings and decisions

- **API01. Validate each stored receipt list.** The RLP iterator can stop at an incomplete child or return no items for a scalar. The RPC formatter could therefore report a successful receipt with missing logs. The decoder now calls the existing strict list validator from `rustaxa-types`. Both legacy empty contract-address representations still decode to null. The formatter regression also checks malformed children, trailing bytes, and the distinction between a 20-byte address and an RLP list with the same payload.
- **API02. Share RPC parameter conversions.** Calls and traces use the same optional field and 256-bit word conversions. Their request-specific defaults remain in the respective handlers. Account registration now clones the existing shared query client directly.
- **API03. Limit GraphQL compatibility work to responses that need it.** Successful requests previously cloned and walked the full selection tree to construct errors. Only an undefined-field error requires a second look at the selection. Named-operation and nested-error tests check operation choice and error locations.
- **API04. Retain the current block query interface.** The GraphQL and RPC block formatters each make one indexed transaction query per result. The consensus query owner reads count and system transaction metadata in these queries. Before adding a bulk interface, measure database reads for hash-only and full responses and compare mixed system and regular transaction order.
- **API05. Retain the current Prometheus labels.** The request histogram retains series by method, IP, and connection type. A cardinality or retention limit would change which series operators can scrape. The limit and treatment of excess labels remain open.

## Validation

All 55 public API tests and 84 types tests passed. The WebSocket suite covers fragmented calls, batches, ordered subscriptions, shutdown, and reuse of the same port. Strict all-target Clippy passed for both packages. The release validator service check matched the reference manifest and exercised JSON-RPC, WebSocket upgrade, GraphQL, and metrics through configured listeners. Commands and exit statuses are in `/home/devbox/artifacts/rustaxa-cleanup/crate-reviews-0d6341c1a/`.
