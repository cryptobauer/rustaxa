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
- **API04. Read each block transaction list in one query.** RPC and GraphQL now read the regular transaction list once, then append system transactions in stored order. Both projections verify system payload hashes. The hash-only projection borrows the regular transaction bytes without copying them. Indexed lookups still serve individual transactions.
- **API05. Bound the RPC duration histograms.** Each validator keeps the first 4,096 distinct combinations of connection type, IP and method until restart. Existing combinations keep accumulating observations. Each additional combination contributes to a histogram with its connection type and `overflow="true"`. That histogram has the same buckets and units. An unfiltered sum includes all observations. Queries that filter by IP or method cover only detailed series.

### Block read measurements

A probe at the RocksDB point-read entry counted row lookups while running the indexed and bulk queries against the same stored block. Each block had one system transaction. The counts exclude the separate block header query, which both paths use. Hash-only and full projections produced the same read counts.

| Regular transactions | Indexed reads | Bulk reads |
| ---: | ---: | ---: |
| 2 | 15 | 4 |
| 128 | 519 | 4 |

The bulk query reads the block hash, period data and system hash list once each, plus one payload per system transaction. These are database calls. Cache state determines physical disk reads.

## Validation

All 55 public API tests and 84 types tests passed. The WebSocket suite covers fragmented calls, batches, ordered subscriptions, shutdown, and reuse of the same port. Strict all-target Clippy passed for both packages. The release validator service check matched the reference manifest and exercised JSON-RPC, WebSocket upgrade, GraphQL, and metrics through configured listeners. Commands and exit statuses are in `/home/devbox/artifacts/rustaxa-cleanup/crate-reviews-0d6341c1a/`.

Follow-up tests compare mixed regular and system transactions with indexed lookups, check missing and mismatched system payloads, and verify counts, sums and bucket boundaries at the histogram cap. The release validator returned the same ordered transactions through RPC hash-only and full block requests and the GraphQL list. Read counts and test output are in `/home/devbox/artifacts/rustaxa-cleanup/public-followups-574043a5e/`.
