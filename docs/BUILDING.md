# Build and test

Run commands from the repository root. For one local validator, install the
prerequisites below, build `rustaxad` and follow the [quickstart](QUICKSTART.md).
The bootnode provides peer discovery and can be built separately.

- [Build the executables](#release-executables) · [Development checks](#development-checks) · [Python checks](#python-checks)
- [Dashboard browser tests](#dashboard-browser-tests) · [Dependency audit](#dependency-audit)
- [Validator stage benchmarks](#validator-stage-benchmarks)
- [Packet pipeline benchmark](#socket-free-packet-pipeline-benchmark) · [Slow-peer benchmark](#authenticated-slow-peer-benchmark)

## Ubuntu 24.04

Install the native build tools for RocksDB, bindgen, and GMP. Install rustup before running Cargo. The repository toolchain file selects Rust 1.100.0 with rustfmt and Clippy.

```sh
sudo apt-get update
sudo apt-get install binutils build-essential clang-18 cmake libclang-18-dev m4 pkg-config python3 python3-venv
```

## macOS

Install Rust with rustup and install Xcode or its Command Line Tools. The
RocksDB build uses `libclang` from the Apple toolchain. If Bindgen cannot find
`libclang` in a custom LLVM installation, set `LIBCLANG_PATH` to the directory
that contains `libclang.dylib`.

## Release executables

Cargo builds the validator by default. The commands below assume the
default Cargo target directory.

```sh
cargo build --locked --release
target/release/rustaxad --version
cargo build --locked --release -p rustaxa-bootnode
target/release/rustaxa-bootnode --version
```

Run `just check-release` to build both Linux release executables and verify that they are position-independent, use full RELRO, and have a non-executable stack. To check binaries from a packaging build, pass their paths to `tests/check-release-hardening` in validator and bootnode order.

Release builds check integer overflow in workspace crates. Use explicit wrapping operations for arithmetic that must wrap.

New installations use `~/.rustaxa` for validator files and the bootnode key.
The validator looks for operator files and chain data in `~/.rustaxa` first,
then in an existing `~/.taraxa` installation.
The bootnode uses an existing `~/.taraxa/taraxa-bootnode.key` when the new key is absent.
Update service commands to use the `rustaxa-bootnode` executable.

## Development checks

Install [just](https://just.systems/man/en/installation.html) for the build and check recipes and the Git pre-commit hook. Run `just --list` to see the available recipes.

Check `git config --get core.hooksPath`. Enable the repository hook with
`git config --local core.hooksPath .githooks` if unset. If a custom hook is in use,
have it invoke [the repository hook](../.githooks/pre-commit).
Activate the [Python environment](#python-checks) before committing.

The hook checks staged whitespace and the 20,000-byte limit on changed Rust
files under `crates/`, then runs `just check` on the working tree. Use
`.githooks/check-staged-file-size --all` to scan the full Git index after
staging. Split large files into cohesive modules and keep their documentation.

`just check` runs the Python checks, checks Rust formatting, runs Clippy, builds the Rustdoc documentation, and runs the workspace tests. Clippy checks production libraries and binaries with the default features. It also checks all targets with the default features and with all features. Rustdoc and the tests use all features. The workspace manifest sets the lint levels. To test a single crate first, use its Cargo package name in the focused command.

Cargo treats lint warnings in local packages as errors. This applies to workspace crates and vendored path dependencies, including when you run Cargo directly.

```sh
cargo test --locked -p rustaxa-network
just check
```

For Rustdoc changes, check private links and examples. Replace `rustaxa-execution`
with the affected library package for the doctest.

```sh
RUSTDOCFLAGS="-D warnings" cargo doc --locked --workspace --all-features --no-deps --document-private-items
cargo test --locked -p rustaxa-execution --all-features --doc
```

For wallet, proof or VRF changes, run the draft-03 reference vectors.
For signer, build, compiler or target changes, also follow the
[VRF release checks](VRF_COMPATIBILITY.md#release-checks).

```sh
cargo test --locked -p rustaxa-vdf --test vrf-draft03
```

Use the [Validator black-box tests](../crates/rustaxa-blackbox/README.md) for public node behavior and the [release qualification guide](RELEASE_QUALIFICATION.md) for execution and restart changes. Branch and commit conventions are in the [repository guidelines](../AGENTS.md).

## Python checks

Use Python 3.12 to install the check tools and script dependencies in a
virtual environment. Activate that environment when running `just check`
or committing with the repository's pre-commit hook.

```sh
python3.12 -m venv ~/.venvs/rustaxa-checks
. ~/.venvs/rustaxa-checks/bin/activate
python3 -m pip install -r dev-requirements.txt
just check-python
```

Ruff checks imports, common bugs, and formatting. Mypy requires annotations
on function parameters and return values. Both tools check the extensionless
Python commands as well as the `.py` files. Run `python3 -m ruff format .`
to apply the formatter.

## Dashboard browser tests

Use Node.js 20 or later and a host with the Chromium system dependencies.
From the repository root, install Playwright in your user cache and run the
tests. They use local fixtures.

```sh
dashboard_deps="${XDG_CACHE_HOME:-$HOME/.cache}/rustaxa/dashboard-tests"
mkdir -p "$dashboard_deps"
npm install --prefix "$dashboard_deps" playwright@1.65.2
"$dashboard_deps/node_modules/.bin/playwright" install --only-shell chromium
NODE_PATH="$dashboard_deps/node_modules" node tests/dashboard/freshness.cjs
NODE_PATH="$dashboard_deps/node_modules" node tests/dashboard/drilldowns.cjs
NODE_PATH="$dashboard_deps/node_modules" node tests/dashboard/packet-activity.cjs
```

## Dependency audit

Install Cargo Deny 0.22.2, then run the report from the repository root.

```sh
cargo install cargo-deny --locked --version 0.22.2
just audit-dependencies
```

The report checks the locked dependency graph for RustSec advisories and approved sources. It returns Cargo Deny's exit status. To save the JSON report, run `just audit-dependencies 2> dependency-audit.jsonl`. Review the report separately from `just check`.

## Validator stage benchmarks

Use a Linux release build on an idle host. Each ignored test prints
`STAGE operation case units wall_ns cpu_ns`. Divide each total by the unit
count. CPU time covers the calling thread or the sum of the arena workers.
The test process also runs setup and correctness checks outside these timers.
Run each filter separately and verify that one test passed.

```sh
for case in stage_transaction_verification transaction_pool_release stage_dag_references stage_vote_quorum
do
    cargo test --locked --release -p rustaxa-consensus --lib "$case" -- --ignored --nocapture
done
for case in guarded_reads_release stage_state_roots
do
    cargo test --locked --release -p rustaxa-storage --features production_integration_test,synthetic-fixtures --lib "$case" -- --ignored --nocapture
done
cargo test --locked --release -p rustaxa-network --lib stage_packet_arena -- --ignored --nocapture
cargo test --locked --release -p rustaxa-public-api --lib rpc_dispatch_release -- --ignored --nocapture
```

Use a private directory for proposal, execution and publication tests.
Create the seed once. Copy it only after the seed process exits. Use a
fresh copy for each run, including the contract test.

```sh
root=$(mktemp -d)
run_stage() {
    RUSTAXA_STAGE_ROOT="$root/$1" cargo test --locked --release -p rustaxa-execution \
        --features production_integration_test --lib "::stages::stage_$2" -- --ignored --nocapture
}
mkdir "$root/seed"
run_stage seed seed
for count in 64 100 1000 4500 10000
do
    cp -a "$root/seed" "$root/$count"
    RUSTAXA_STAGE_COUNT="$count" run_stage "$count" proposal
done
cp -a "$root/seed" "$root/contract"
run_stage contract contract
```

The transfer fixture defaults to one sender and 16 recipients. For a
multi-sender run, set `RUSTAXA_STAGE_SENDERS` from 1 to 128 before creating
a new seed. Keep it set for the proposal runs. Use at least one transfer
per sender. Transfers rotate through funded senders with consecutive nonces.
Use the default seed for the contract case. Set
`RUSTAXA_STAGE_RECEIVERS` to a value from 1 to 128 to vary address reuse.
The signed candidate uses a retained DAG block and skips DAG admission.
The first check follows a store scan. The scheduler samples use warm
application state. Each receipt lookup group reads 64 receipts after
reopen. Compare the fixture and commit digests across runs. Keep inclusive
timers separate when reporting totals.

## Socket-free packet pipeline benchmark

Run the benchmark on Linux with the normal build tools. Use a separate
shell for benchmark settings so `CARGO_TARGET_DIR` and CPU affinity settings
do not affect later builds. Replace the example paths with writable paths.

The benchmark generates signed
fixtures and opens private stores on the host. The default case checks 128
input packets and 256 unique transaction admissions through the native
scheduler, then checks exact outputs from a separate gossip pass. It starts
with decoded, owned packet bytes and ends at an in-memory writer.

```sh
export CARGO_TARGET_DIR=/path/to/artifacts/target
export RUSTAXA_PIPELINE_STATE=/path/to/artifacts
mkdir -p "$RUSTAXA_PIPELINE_STATE"
cargo bench --locked -p rustaxa-execution --features packet_pipeline_bench --bench packet_pipeline
cargo test --locked -p rustaxa-execution --features packet_pipeline_bench --test packet_pipeline
cargo test --locked --release -p rustaxa-execution --features packet_pipeline_bench --test packet_pipeline packet_pipeline_socket_parity -- --ignored
```

Only the last command opens loopback sockets. The benchmark feature is for
local tests and measurements. The default validator build excludes the benchmark
transport and probes.

For capacity checks, prebuild the benchmark and reserve the measurement host.
Use the same affinity, storage device and fixture arguments for each trial.
These examples keep the scheduler on CPU 2 and the source on CPU 3. Select
valid CPUs for the host. Use `--help` to list cases and fixture controls.

```sh
export RUSTAXA_PIPELINE_SCHEDULER_CPU=2
export RUSTAXA_PIPELINE_PRODUCER_CPUS=3
taskset -c 2,3 cargo bench --locked -p rustaxa-execution --features packet_pipeline_bench --bench packet_pipeline -- --case steady --groups 1024 --warmup-groups 128 --gossip-ms 20
taskset -c 2,3 cargo bench --locked -p rustaxa-execution --features packet_pipeline_bench --bench packet_pipeline -- --case fresh --gossip-ms 20
taskset -c 2,3 cargo bench --locked -p rustaxa-execution --features packet_pipeline_bench --bench packet_pipeline -- --case paced --groups 5200 --warmup-groups 128 --unique-groups 32 --rate 2000 --gossip-ms 20 --collector --allow-overload
```

Use the vote and transaction cases to isolate scheduler costs. The vote
cases check distinct votes, replay from multiple sources, and replay beyond
the verification cache's capacity. The warm transaction case keeps the
packet width at eight and varies the number of senders. The fresh case uses
new signed members from distinct senders.

```sh
cargo bench --locked -p rustaxa-execution --features packet_pipeline_bench --bench packet_pipeline -- --case vote-repeated --groups 256
cargo bench --locked -p rustaxa-execution --features packet_pipeline_bench --bench packet_pipeline -- --case tx-warm-known --senders 8
cargo bench --locked -p rustaxa-execution --features packet_pipeline_bench --bench packet_pipeline -- --case tx-fresh --senders 8
```

The DAG profiles check exact relays, source knowledge, canonical storage
bytes and final packet reservations. They build and sign inputs before timing.
The mixed profile keeps the new-block offer rate fixed when the copy count
changes. The reported packet rate includes duplicate offers.

```sh
cargo bench --locked -p rustaxa-execution --features packet_pipeline_bench --bench packet_pipeline -- --case dag-repeated --groups 1024
cargo bench --locked -p rustaxa-execution --features packet_pipeline_bench --bench packet_pipeline -- --case dag-fresh --groups 256
cargo bench --locked -p rustaxa-execution --features packet_pipeline_bench --bench packet_pipeline -- --case dag-mixed --groups 256 --rate 250 --copies 2
```

Set `RUSTAXA_PACKET_PIPELINE_DAG_PROPOSERS=4` on the fresh case to run
a separate corpus with four eligible proposers. This case also checks
one replay after the fresh work drains. Compare the historical corpus
and the multi-proposer corpus in separate trials.

Set `RUSTAXA_PIPELINE_DAG_CPU=1` for separate stage diagnostics. This mode
counts DAG stage calls and measures their scheduler CPU time by terminal
outcome. Keep it off when measuring throughput.

Standard output contains one JSON object per trial. Schema version 1 identifies
the fixture, host, instrumentation, packet and member counts, sink accepts,
dispatch and delivery boundaries, CPU and elapsed time. Admission ends after
handlers and their immediate effects release all packet reservations. Delivery
also includes the requested production gossip pass and its acknowledgments.
Use `--exact` for per-object delivery latency and canonical output checks.
The offer window reports scheduler completions during load and records any
warm-up backlog at its start and pending work at its end. Each joined row
checks terminal outcomes by kind and native transaction member results,
including known members. The paced overload case accounts for rejected
offers and stale-session drops. Check those counts before using its completion
rate as a capacity result. The fresh case uses separate funded accounts for
warm-up. Its measured admission cohort records the unique member ratio and
scheduler plus producer CPU per new transaction. Useful transaction counts
in these fixtures measure native admission. Use finalized-chain observations for finalized
throughput.

To compare revisions, build each from a clean worktree with the same toolchain,
Cargo feature and release settings. Use `--no-run` to build ahead of the
measurement. Run the two binaries in alternating order for at least five
pairs. Run the exact smoke for both builds first. Use the same arguments and
hardware placement, and keep each JSON row. If you run an archived binary
from another checkout, set `RUSTAXA_PIPELINE_REVISION` to its source revision.
Compare fixture digests, terminal outcomes, admitted and delivered members
per sink, and final reservations before comparing rates and latency. Vary the
collector in separate paired runs to measure probe overhead.

## Authenticated slow-peer benchmark

This fixture measures delivery of votes to a healthy TCP peer while
the validator sends a large PBFT sync response to a second peer. The slow condition pauses the sync
receiver after bytes reach its socket. Each trial compares this condition
with a continuously reading receiver. Both check full sync payload bytes,
vote identity and order, and effect acknowledgments after write completion.

```sh
cargo test --locked --release -p rustaxa-execution --features packet_pipeline_bench --test packet_pipeline_slow_peer packet_pipeline_slow_peer_smoke -- --exact
cargo test --locked --release -p rustaxa-execution --features packet_pipeline_bench --test packet_pipeline_slow_peer packet_pipeline_slow_peer_release -- --ignored --exact --nocapture
```

To save results, set `RUSTAXA_SLOW_PEER_RESULTS_DIR` to an existing output directory for the
per-packet CSV records. Set `RUSTAXA_SLOW_PEER_FIRST` to `healthy` or
`slow` to alternate condition order. Compute excess p99 by subtracting the
healthy condition's offer-to-receipt p99 from the slow condition's p99 in
the same trial. Compare excess across paired revisions. The sync data is
an egress fixture. Admission and finalized throughput require separate
workloads.

To sweep simultaneous sync sessions, run the saturation case with each
of `1`, `2`, `4` and `5`. Set `RUSTAXA_S8_WRITER_RESULTS_DIR` to
an existing empty directory for the two receipt traces. The case checks
two independent healthy sinks, exact sync and gossip bytes, and
native acknowledgments after the socket writes return.

```sh
RUSTAXA_S8_SLOW_SESSIONS=5 cargo test --locked --release -p rustaxa-execution --features packet_pipeline_bench --test packet_pipeline_slow_peer saturation::packet_pipeline_writer_saturation_release -- --ignored --exact --nocapture
```

For higher concurrency, use `saturation::packet_pipeline_writer_sweep_release`.
Set `RUSTAXA_S9_WRITER_SESSIONS` to `1`, `4`, `5`, `6`, or `8`.
Set `RUSTAXA_S9_WRITER_SYNC_MIB` to `8`, `23`, or `33`.
Set `RUSTAXA_S9_WRITER_TRIAL` to an integer from `1` through `5`.
Give each trial a separate empty directory in
`RUSTAXA_S9_WRITER_RESULTS_DIR`. The trial number selects distinct vote and
transaction objects. Use the same trial number and reader order on both
revisions.

```sh
RUSTAXA_S9_WRITER_SESSIONS=6 RUSTAXA_S9_WRITER_SYNC_MIB=8 RUSTAXA_S9_WRITER_TRIAL=1 \
  cargo test --locked --release -p rustaxa-execution --features packet_pipeline_bench \
  --test packet_pipeline_slow_peer saturation::packet_pipeline_writer_sweep_release \
  -- --ignored --exact --nocapture
```

Each reader condition checks 200 distinct vote packets and 200 distinct
gossip packets at each healthy sink. The CSV distinguishes offers planned
during the sync pause from later offers. It includes actual offer, receipt,
acknowledgment, ready-barrier job count and charged bytes. Keep the full
offer series and the overlap subset when comparing p99. Use the reported
per-response charge to determine whether concurrent requests exceed the
byte limit.
