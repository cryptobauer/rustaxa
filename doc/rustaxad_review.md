# Rustaxad review

The review covers all 13 tracked paths under `rust/crates/rustaxad` at `5d873ad6d`. The Cargo binary `rustaxad` starts the validator. The Rust-enabled CMake install target packages its release binary. [Install target](https://github.com/cryptobauer/rustaxa/blob/49cb9efa49cc7f2357df7387282a219a040b8951/programs/taraxad/CMakeLists.txt)

## Startup and shutdown

With the qualified devnet TOML, wallet, genesis and store pair, the main thread blocks SIGINT and SIGTERM before it starts workers. The configuration resolver borrows the original GNU/Linux argument bytes once so it can erase command-line keys. A version request prints Cargo and Git metadata and exits. For a node request, the daemon checks free space, binds the selected wallet identities to the keys, opens the production application and starts logging. It then starts the peer host, metrics and configured public services. The consensus worker signs through the bound keys and sends validated observations to the services. The main thread reports readiness and then polls for service events or a stop signal. [Startup](../rust/crates/rustaxad/src/main.rs) · [Service ownership](../rust/crates/rustaxad/src/services.rs)

A stop request wakes consensus waits, closes WebSocket admission and signals the peer worker before the main thread joins consensus. Shutdown then stops HTTP, GraphQL, metrics and the peer worker, drains final observations, finishes WebSocket delivery and closes the logs. An HTTP bind failure during startup returns an error before readiness. The listeners already created, the host and the log watcher release their resources as their owners drop. [Process waits](../rust/crates/rustaxad/src/process.rs) · [Logging shutdown](../rust/crates/rustaxad/src/logging.rs)

## Coverage

| Paths within the crate | Caller and observable result | Decision |
| --- | --- | --- |
| `Cargo.toml`, `build.rs` | Cargo links the config, application, consensus, network, public API and codec owners. The build script reads Git metadata for the version response. Only the tests use tempfile. | Retain |
| `src/arguments.rs`, `src/main.rs`, `src/process.rs` | Main resolves arguments before service threads start. It reads free space with statvfs, owns the scoped consensus worker and consumes blocked signals through sigtimedwait. The condition variable wakes pending and subsequent waits on stop. | Retain |
| `src/observation.rs` | The consensus observer checks transaction, DAG and pillar hashes, or the shape of a durable FinalChain notification. Only accepted observations reach metrics or RPC. The report retains the effect ID. | Retain |
| `src/services.rs`, `src/services/network.rs` | Service startup selects listeners, maps peer addresses, identities and pressure limits, and starts discovery with persisted routes. The daemon tick delivers observations and HTTP log records. | D02 |
| `src/services/rpc_config.rs` | RPC startup projects the selected genesis values and reference defaults for the public Taraxa API. The application opens the complete genesis independently. | Retain |
| `src/logging.rs`, `src/logging/format.rs`, `src/logging/tests.rs` | The writer filters by profile, formats each selected sink and serializes rotation with writes. The reload worker keeps the current sinks if a replacement fails. Existing tests exercise format fields and errors, rotation triggers, retention, shared files and reload retry. | Retain |
| `src/logging/file.rs` | The file sink opens a regular file, selects a counter, archives closed files without replacing another archive and prunes matching closed files. | D01 |

## Findings and fixes

- **D01. Preserve access restrictions when archiving across filesystems.** The cross-device copy created the archive with default permissions. With a source mode of 0600 and a umask of 0022 the old daemon created a 0644 archive. The copy now supplies the source access bits at creation, subject to the process umask. A unit test checks private access, byte contents and preservation of an existing archive after a name collision. [Archive copy](../rust/crates/rustaxad/src/logging/file.rs)
- **D02. Enable network observations only for a configured RPC consumer.** Each validator previously created a queue for transaction and DAG notifications. Without RPC, the daemon discarded the events on each poll. The worker could still clone an admitted DAG block, acquire the queue lock or pause ingress at the observation limit. Startup now uses the same enabled RPC connection to select the queue and start its consumer. HTTP-only filters and WebSocket subscriptions both qualify. GraphQL and metrics do not consume this queue. No throughput measurement was made. [Service selection](../rust/crates/rustaxad/src/services.rs) · [Network settings](../rust/crates/rustaxad/src/services/network.rs) · [Ingress selection](../rust/crates/rustaxa-execution/src/production_owner/socket_host.rs) · [Queue limits](../rust/crates/rustaxa-execution/src/production_owner/socket_host/queries.rs)

## Validation

| Check | Result |
| --- | --- |
| Locked package tests, strict package Clippy and release build | Six tests passed. Clippy and the release build passed. CLI version output matched Cargo and Git. |
| Cross-device archive through the release executable | The active file was on device 156 and the archive on device 66309. The baseline binary at `08eac27ca` had the same logging source as the reviewed revision. Under umask 0022 it copied a 0600 source as 0644. The updated binary archived it as 0600. Under umask 0077 it archived a 0644 source as 0600. Each run preserved the marker, logged shutdown, removed the active file and exited with status 0 after SIGINT. |
| Public services and logging | The release suite passed its reference comparisons. It covered HTTP-only RPC, WebSocket upgrade, GraphQL queries, metrics-only operation, and logging reload and restart. It did not measure queue pressure under peer traffic. |
| Startup failure and retry | An occupied GraphQL HTTP port caused startup failure before readiness. A subsequent start reused the configured service ports after the collision cleared. |
| Qualified store and SIGTERM restart | The release node matched the reference head of `0x4` and balance of `0x10` after restart. |

The commands, exit codes and output are in `/home/devbox/artifacts/rustaxa-cleanup/crate-reviews-0d6341c1a/`. The cross-device reference and fixed runs are recorded in `validator-archive-baseline.log` and `validator-archive-after.log`. The fixture is in `validator/archive.py`.
