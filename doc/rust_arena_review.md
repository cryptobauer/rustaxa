# Rustaxa arena review

The review covers all six paths tracked under `rust/crates/rustaxa-arena` at `0d6341c1a`. The network packet store is the production consumer.

## Packet handoff

`PacketStore::store` reserves a slot, charges the packet bytes, copies the payload, and publishes its handle in a `NetworkEvent`. A byte-limit failure drops the unused reservation. With one slot and a four-byte budget, the network test dispatches `b"data"`, reads the original source and bytes, and then stores `b"next"` in the released capacity. Dropping the event calls `Arena::retire` before releasing the byte charge. Retirement waits for a reader, checks the handle again under the lock, increments the slot generation, and drops the old payload after unlocking. [Production caller and tests](../rust/crates/rustaxa-network/src/events.rs)

## Coverage

| Paths relative to the crate | Reviewed behavior | Disposition |
| --- | --- | --- |
| `Cargo.toml` | Library and benchmark dependency boundaries | A02 |
| `src/lib.rs` | Public module used by the network store and benchmark | Retain |
| `src/arena.rs` | Bounded scan, reservation ownership, publication, borrowing, poison recovery, retirement, and stale handles | A01, A03 |
| `src/arena/tests.rs` | Foreign and stale handles, reservation drop, exhaustion, poison recovery, and default handle | A01 |
| `src/arena/tests/concurrent.rs` | Concurrent producers, reader exclusion, racing retirement, and reuse across threads | Retain |
| `benches/arena_bench.rs` | Synthetic insert and FIFO cases, channel handoff, and multistage packet processing | A02, A04 |

## Findings and fixes

- **A01.** The derived `SlotId::default()` matched the first slot published by the first arena in a process. A caller could retire that value without having received its handle. Preserve the public `Default` implementation and use an out-of-range index. The regression sets the arena ID to zero to reproduce the original collision in any test order. It checks that retirement rejects the default handle and leaves the published value available.
- **A02.** The library had no references to chrono, ethereum-types, RLP, rustaxa-types, or slab. Remove their direct manifest and lockfile edges. Only the benchmark uses bytes, so move it to development dependencies. The library, tests, and benchmark compile with the reduced dependencies.
- **A03.** The stored capacity duplicated the length of the fixed slot vector. Read its length in `Arena::size`. Existing capacity tests cover creation, insertion, removal, and reuse.
- **A04.** Criterion batches could allocate several complete arenas or start workers for several pipelines before timing the first input. Set the batch size to one iteration for these resource-owning inputs. Remove unused clone and default implementations from the synthetic packet. All benchmark scenarios run in test mode. No throughput comparison was made.

## Validation

Run from the Rust workspace with the locked dependencies.

| Command | Result |
| --- | --- |
| `cargo test --locked -p rustaxa-arena --all-targets` | 27 unit tests and 13 benchmark scenarios passed |
| `cargo clippy --locked -p rustaxa-arena --all-targets -- -D warnings` | Passed |
| `cargo test --locked -p rustaxa-network --lib events::tests` | Four packet-store tests passed, including byte pressure, dispatch rejection, and panic recovery |

The command output and exit statuses are in `/home/devbox/artifacts/rustaxa-cleanup/crate-reviews-0d6341c1a/arena/`.
