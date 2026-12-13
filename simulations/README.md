# Run a local validator network

## Run the live dashboard

For a live demo, start in the repository root on macOS or Linux. For a
test harness, see [Compose integration](#integrate-with-another-test).
For repeatable workloads, see [scenario selection](#run-scenario-definitions-with-pytest).

```sh
just dashboard
```

By default, Compose builds the release validator from the checked-out source
inside Ubuntu for the selected container architecture. Both images use that
executable. On Apple Silicon, the default build works with a macOS executable
already present in `target/release`.

The launcher builds missing images and tags them with the project name. Later
launches reuse those images, including after `docker compose down`. Use a new
project name to build and test a new validator against a fresh chain.

For direct Compose use, set the same image names. Run the build command once
for a new project. On each launch, generate a fresh ID and run `up`.

```sh
export RUSTAXA_VALIDATOR_IMAGE=localhost/rustaxa-dashboard-validator:dev
export RUSTAXA_TOOLS_IMAGE=localhost/rustaxa-dashboard-tools:dev
docker compose -p rustaxa-dashboard -f simulations/compose.yaml \
  -f simulations/compose.dashboard.yaml build consensus-node-0 init
RUSTAXA_DASHBOARD_LAUNCH=$(python3 -c 'import uuid; print(uuid.uuid4())') \
  docker compose -p rustaxa-dashboard -f simulations/compose.yaml \
  -f simulations/compose.dashboard.yaml up --no-build --abort-on-container-failure
```

Use Docker with a Compose provider that supports
`up --abort-on-container-failure`. Check with `docker compose up --help`.
Use a fresh UUID for each dashboard launch. Initialization and readiness record
this ID on the state volume. Activity waits for both records to match its own
ID before it takes the funded senders, including after an interrupted launch.

Initialization prepares one validator and one RPC node. The readiness job submits a funded
transfer and confirms its block on both nodes. The activity service then
sends one signed payment per second by default. Open
<http://127.0.0.1:8080> and select a payment to see its details. The dashboard
port is published on host loopback. The validator's private dashboard retains
its loopback listener.

Press Ctrl-C to stop the foreground demo. With rootless Podman 5.4.2 and
podman-compose 1.5.0, the caller can return exit status 1 before the provider
stops the services. The provider can also leave exited containers and the
network behind. Give it time to finish. If the dashboard still responds
or you need to remove the remaining project resources, run this command
in another terminal. Use the project name from your launch if it differs
from `rustaxa-dashboard`.

```sh
docker compose -p rustaxa-dashboard -f simulations/compose.yaml \
  -f simulations/compose.dashboard.yaml down
```

This removes the project's containers and network and keeps its state and
evidence volumes. Launch the same command with the same project name to
resume the chain with the saved validator binary. Use a new project if you
build a different binary. Set `RUSTAXA_TPS` to change the offered rate. To
run a second demo, select a distinct project and port.

```sh
RUSTAXA_DASHBOARD_PORT=8082 RUSTAXA_TPS=2 just dashboard second-demo
```

The initialization result and funded receipt are separate from wallets,
genesis, and node databases.
The readiness job writes `readiness.json` and a receipt file keyed by the
transaction hash. Read the retained report from the default evidence volume
even after the containers have been removed:

```sh
docker run --rm -v rustaxa-dashboard_evidence:/evidence:ro \
  localhost/rustaxa-dashboard-tools:dev cat /evidence/readiness.json
```

If init reports `Validator binary differs from the prepared run`, the current
tools image contains a different executable from the one recorded in
`/storage/run/run.json`. To keep the chain, select the original image pair
with `RUSTAXA_VALIDATOR_IMAGE` and `RUSTAXA_TOOLS_IMAGE`. Older dashboard
launches used `localhost/rustaxa-compose-validator:dev` and
`localhost/rustaxa-compose-tools:dev`. If the original images are unavailable,
`just dashboard rustaxa-dashboard-fresh` starts a separate chain and keeps the
old volume available for recovery.

On startup failure, inspect the Compose output and the evidence volume for
`initialization-error.txt` or `readiness-error.txt`. To reset a disposable
demo, use a new project name or use the preceding `down` command with
`--volumes` after saving the evidence. The latter removes **both** named
volumes for that project.

### Select a different executable

To package a prebuilt Linux release executable at `target/release/rustaxad`,
run `RUSTAXA_BINARY_SOURCE=local just dashboard`. To select a debug build,
supply its path instead.

```sh
cargo build --locked --bin rustaxad
RUSTAXA_LOCAL_BINARY=target/debug/rustaxad just dashboard rustaxa-debug
```

For direct Compose commands, set the same environment variable before
`docker compose`. To use a Linux executable built elsewhere, place it at
`target/container/rustaxad` and set
`RUSTAXA_LOCAL_BINARY=target/container/rustaxad`.

Use a Linux executable that runs on Ubuntu 24.04 and matches the container
architecture. Both static and dynamically linked executables are supported.
Check the format and architecture with `file target/release/rustaxad` and
the image architecture with `docker run --rm ubuntu:24.04 dpkg --print-architecture`.
Use an AArch64 ELF executable for an `arm64` image or an x86-64 ELF executable
for an `amd64` image. A native macOS executable uses Mach-O format.
Set `RUSTAXA_BINARY_SOURCE=source` to force the source build even when a local
path is set.
Use a fresh project when switching to a different executable. To resume an
existing project, keep the executable that initialized its state.

### Rootless Podman through the Docker command

Select a Compose provider and use one container per service. For example,
with a rootless Podman installation that supplies the `docker` command:

```sh
export PODMAN_COMPOSE_PROVIDER=/path/to/podman-compose
export PODMAN_COMPOSE_IN_POD=false
```

For the dashboard's named volumes, use the default rootless UID mapping.
For pytest, `check-simulation`, or manual bind mounts owned by the invoking user,
set `PODMAN_USERNS=keep-id` in that shell. These are host settings. The
commands in this guide all use the Docker CLI. Use the init and readiness job
exit codes below to check startup from an automated caller.

### Integrate with another test

Use a unique Compose project name for each test. The base file starts one
validator and one RPC node. Add the integration overlay for five validators
and one RPC node. If you bind mount state and evidence, use separate directories
so that you can keep the reports when you remove the state.

```sh
docker compose -p rustaxa-integration -f simulations/compose.yaml \
  -f simulations/compose.integration.yaml build
docker compose -p rustaxa-integration -f simulations/compose.yaml \
  -f simulations/compose.integration.yaml up -d --no-build init
init_id=$(docker ps -a -q \
  --filter label=com.docker.compose.project=rustaxa-integration \
  --filter label=com.docker.compose.service=init)
test -n "$init_id" && test "$(docker wait "$init_id")" = 0
docker compose -p rustaxa-integration -f simulations/compose.yaml \
  -f simulations/compose.integration.yaml up -d --no-deps --no-build \
  consensus-node-0 consensus-node-1 consensus-node-2 consensus-node-3 \
  consensus-node-4 rpc-node-0 ready
ready_id=$(docker ps -a -q \
  --filter label=com.docker.compose.project=rustaxa-integration \
  --filter label=com.docker.compose.service=ready)
test -n "$ready_id" && test "$(docker wait "$ready_id")" = 0
docker compose -p rustaxa-integration -f simulations/compose.yaml \
  -f simulations/compose.integration.yaml port rpc-node-0 7777
```

Run the commands in order. Stop if either `init` or `ready` fails.
Before using RPC, check the readiness report from the `ready` job.
Its output file `/evidence/readiness.json` contains the chain ID, genesis hash, node names,
and finalized transfer. Copy it from the job with `docker cp`, or read it
from the project's evidence mount. On the host, use the reported port at
`127.0.0.1`. A container on the project's default network uses
`http://rpc-node-0:7777`.

Use `docker compose stop consensus-node-0` and `start consensus-node-0`
with the same project and files to stop and start a validator. For a fresh
readiness result after a restart, run `docker compose run --rm --no-deps -T
ready`. To recreate containers, use `down` followed by the same startup
commands. Save `docker compose logs` and `docker compose config` with your
evidence before `down`.

Each project allows one runner to use its funded senders at a time. This
includes the readiness job, dashboard activity, Compose workloads, and pytest
workloads. A competing runner exits with an error before it can submit a
transfer. Use a different project for an independent workload. If a payment
from another runner is still pending, check its receipt or resume the runner
that recorded it before using those senders again.

The dashboard stops with an error if the validator rejects a new payment. If
an earlier submission may have been admitted, the dashboard keeps the payment
record, including when a retry is rejected. Restarting can retry that same
payment. The dashboard relay reports an error when the validator dashboard
remains unreachable for more than three seconds during normal operation.
An intentional project stop does not count as an upstream failure.

Use the workload service for standalone measurements. It exits nonzero when
a threshold fails and emits its JSON report on standard output. Rebuild the
tools image after updating the checkout so the image has the current workload
module.

```sh
docker compose -p rustaxa-integration -f simulations/compose.yaml \
  -f simulations/compose.integration.yaml --profile workload run --rm --no-deps -T workload \
  load --rates 5 --duration 20 --warmup 5 > load-report.json
```

For stepped stress use `stress --rates 5,10,20 --duration 20`. See
`workload --help` for workload settings. After an interrupted workload, the
next invocation waits for the finalized nonce to advance past each recorded
submission. If that wait expires, check the reported transaction receipt
before retrying. A local deadline that expires before submission leaves the
nonce available for retry.

The external acceptance caller uses only Docker and host JSON-RPC. It
exercises restart, isolation, failures, and bounded workloads. Failed runs
retain state and evidence with a direct Compose resume command. Successful
runs remove their disposable state and retain evidence.

```sh
python3 simulations/check-simulation --profile integration --build
```

Use `--profile demo` for the small network. Record the engine and Compose
provider versions. For each supported engine and platform, run both profiles
on the same revision. Check Docker and rootless Podman on native Linux amd64
and arm64. Record the selected image digests, restart results and workload
reports for each combination. Mark untested combinations as unverified.

For released images use `--validator-image` and `--tools-image` without
`--build`. Select a validator and tools image built from this Compose
Dockerfile and the same source. The validator image includes the startup
check at `/opt/compose_node.py`.

## Run scenario definitions with pytest

Install the scenario dependencies and list the catalog. Collection and
definition validation work without a container engine.

```sh
python3 -m pip install -r simulations/requirements-dev.txt
just simulation-list
```

Before running scenarios, build the local image pair with the integration topology.

```sh
docker compose -p rustaxa-scenario-build -f simulations/compose.yaml \
  -f simulations/compose.integration.yaml build
```

Choose a command by scope.

| Scope | Command |
| --- | --- |
| One restart case | `just simulation-case recovery/validator-restart` |
| Integration checks | `just simulation-integration` |
| Steady workloads excluding soak | `just simulation 'steady and not soak'` |
| All load scenarios including soak | `just simulation-load` |
| All stress scenarios | `just simulation-stress` |
| Filter by pytest marker and name | `python3 -m pytest simulations/scenario_suite.py -m load -k steady` |

Device and container runtime versions belong in the qualification report.
Ordinary pytest discovery runs the framework tests and skips this explicit
scenario file. An empty selection returns pytest exit code 5. The integration
checks cover transfer and resume, restart and the short steady workload.

For each selected item, pytest starts an isolated network and writes
`scenario-report.json` in the project's artifact directory. It collects
evidence before removing disposable state. A failed case retains its database,
genesis, and wallet files. Use the report's `state_path` and `resume_command`
to continue that run. Evidence and state must use disjoint locations.
The default state root is `~/.local/state/rustaxa/simulation`, or
`$XDG_STATE_HOME/rustaxa/simulation` when set. To use another state root,
pass `--simulation-state-dir` to pytest or `--state-dir` to `check-simulation`.

Use `--simulation-set NAME=JSON` to override a selected scenario parameter and
`--simulation-set expect.NAME=JSON` to override a threshold. Supply a separate
option for each value. The report records the source digest and overrides.
Use a shorter window to check soak mechanics, and report its duration when
comparing results.

### Find sustained congestion

```sh
just simulation-case stress/adaptive-congestion
```

The scenario uses five validators and one RPC node. It starts at 2 TPS and
doubles up to the configured ceiling. Each new rate has a 12-second warmup and
a 36-second measurement window. A suspected rate gets a second measurement
window on the same submission schedule. Slots that expire during the pause for
chain sampling count against generator coverage. The report shows the pause
and the number of slots that expired before offering resumed. Workers keep
their pending transactions across windows. One final drain starts after the
scenario stops offering transfers.

The default ramp takes about five minutes if every rate stays healthy, plus
startup and cleanup. Confirmations can extend the run. Offering is capped at
300 seconds and the final drain at 30 seconds. The pytest lifecycle timeout
also applies to readiness, agreement checks, and their RPC calls separately
from the offering budget. Use `--simulation-timeout` if Compose startup or
shutdown needs more time on the host. Use the exact pytest ID to set a smaller
ceiling or change the offering budget.

```sh
python3 -m pytest --capture=tee-sys \
  'simulations/scenario_suite.py::test_scenario[stress/adaptive-congestion]' \
  --simulation-set max_rate_tps=8
```

The console prints attempted, accepted, and observed finalized TPS for each
measurement. `scenario-report.json` contains the applied settings, raw counts,
rate decisions, and chain observations. A measurement flags a rate when the
successful receipt count falls below 90% of acceptances and accepted backlog
grows by at least 10% of acceptances and at least two transactions. The runner
checks polling health and uses finalized blocks to see whether unobserved
receipts could explain the growth. Latency percentiles use the submission
cohort and include late observations through the reported cutoff. The report
lists censored transfers that still had no terminal receipt at that cutoff.

| Stop reason | Interpretation |
| --- | --- |
| `congestion_found` | Two complete windows at the same rate showed congestion. The report includes the first congested offered rate and its observed finalized TPS. |
| `ceiling_reached`, `stage_limit`, `time_limit` | The last healthy offered rate is a lower bound if at least one complete window was healthy and no confirmation remains pending. |
| `generator_limited` | The configured generator could not deliver the rate. Check slot coverage and local limits by phase. |
| `measurement_inconclusive` | The receipt or chain observations could not establish a verdict. |
| `execution_error` | Check rejected or ambiguous submissions, failed receipts, and node or chain errors. |

An actual receipt polling failure in a partial window gives
`measurement_inconclusive`. If the offering deadline prevents a receipt
observation, the runner can still report `time_limit` based on the valid
windows it completed.

The last healthy and first congested rates describe the tested host, seed,
topology, and workload. If the first tested rate is congested, the healthy
bound is empty. An unresolved confirmation, incomplete drain, or failed
agreement check fails pytest and retains the run state. The report preserves
the discovery stop reason when drain alone fails.

### Select a network demonstration or test

| Scenario ID | What a passing report shows |
| --- | --- |
| `demo/payment-inclusion` | The finalized block contains the payment at the reported transaction index. Its value matches the change in the recipient’s balance. |
| `load/two-sender-transfers` | Two funded accounts submit at a combined two transfers per second for a 20-second measurement. The report checks finalization, rejection, and backlog after drain. |
| `recovery/rpc-node-outage` | A validator accepts a transfer while the RPC node is stopped. After restart, all nodes agree on the receipt and its block. |

Run one case with `just simulation-case demo/payment-inclusion`. Substitute another scenario ID to select it.

### Add a parameter-only scenario

Copy `simulations/scenarios/load/steady-transfers.json` to
`simulations/scenarios/load/steady-three-tps.json`. Change its purpose and
set `parameters.rates_tps` to `[3]`. The setup is the integration profile.
The action is sustained signed transfers. The outcome is the configured
receipt fraction and a cleared backlog. Run it by exact ID.

```sh
python3 -m pytest 'simulations/scenario_suite.py::test_scenario[load/steady-three-tps]'
```

The new file is automatically selected by `-m load` and
`just simulation steady-three-tps`. It needs no Python registry entry or just recipe.

Latency percentiles in catalog transfer reports use fixed-size buckets. The
reported percentile is the largest observation in its bucket. Its rounding
is at most about one millisecond below one second and about 1.6 percent at
higher latencies. Resource reports retain at most 120 snapshots. Running
per-node RSS peaks are retained separately so a long soak can still detect a
limit breach after old snapshots are dropped.

Burst recovery uses successful receipts for transfers submitted during the
baseline phase, including receipts observed later. The recovery timer starts
when burst submissions end. `recovery_seconds` sets how long recovery submissions
continue. `expect.recovery_timeout_seconds` sets the deadline for the burst
backlog to clear. `expect.recovery_observation_seconds` sets the receipt
observation deadline and can extend into drain. If omitted, it uses the
backlog timeout. Both deadlines are offsets from recovery start. The default
burst scenario submits for 18 seconds, requires the burst backlog to clear
within 18 seconds, and observes receipts for 26 seconds. The extra observation
time lets transfers from the final recovery slots contribute receipts during drain.

The recovery cohort contains transfers submitted from recovery start up to
but excluding the observation deadline. Its p95 rank uses the full cohort
size. A successful receipt can prove the latency target only if it is observed
by the deadline.
Each unconfirmed transfer contributes its age at the deadline as a lower
bound, even if it later finalizes during drain. The report gives the cohort
size, receipt count, required rank, and latency verdict. The reported p95 is
an upper bound from the receipts observed by the deadline. If the observed
receipts do not reach the required rank, the report leaves it unset.
Insufficient observations fail the latency criterion. Burst backlog clearance
is checked separately.

### Measure a sustained rate and repeated bursts

```sh
just simulation-case load/sustained-transfer-capacity
just simulation-case stress/repeated-burst-recovery
```

The sustained case offers 8 TPS with a 12-second warmup and a 45-second
measurement. It requires at least 6.5 finalized TPS during measurement, a
submission-cohort p95 of at most 10 seconds, at least 99 percent successful
finalization, zero rejections, and zero remaining transfers after drain.
These are host-specific targets calibrated on a Linux amd64 development
machine with a rootless container runtime.

For sustained capacity, compare each stage's offered rate with
`measurement.achieved_submission_tps` and `measurement.finalized_tps`.
Finalized TPS counts successful receipts observed during measurement. It
includes receipts for warmup transfers that arrive in that window. The
submission-cohort p95 includes successful receipts for measurement transfers,
including ones observed during drain. `drain.successful_finalized` counts
all successful receipts observed during drain, including any warmup receipts.
A stage can clear its final backlog and still miss the throughput target.
For steady and staircase loads, a generator limit during warmup or measurement
makes the stage fail with `generator_saturated` and marks it `inconclusive`.
`generator_limits_by_phase` identifies the affected phase. Staircase calibration
gives `first_inconclusive_rate_tps` for the first affected rate. Use passing
stages to establish tested rates for that host and configuration.

Repeated burst recovery establishes a 2 TPS baseline, then runs three cycles
on the same chain. Each cycle submits at 5 TPS for 12 seconds and returns to
2 TPS for 18 seconds. The burst backlog has 18 seconds to clear, and receipt
observation has a 26-second cutoff from recovery start. The driver keeps
pending work across cycle boundaries and drains once at the end. Each cycle's backlog deadline and receipt observation
cutoff run from its own recovery start. A receipt observed during the next
cycle still belongs to the phase that submitted the transfer. The observation
cutoff covers the whole recovery submission window and must precede the
final drain deadline, which excludes receipts received at that deadline.
Extending the cutoff therefore keeps the submission cohort fixed.

`stages[0].cycles` gives each cycle's boundaries, generator limits, backlog
clearance, observation count, p95 rank and verdict. `first_failed_cycle`
gives the first cycle to fail a cycle check and the criterion it failed.
Later passes and a clean final drain cannot remove that failure. At final
drain, each cycle counts outstanding transfers submitted during its burst
and recovery. A cycle fails `outstanding_after_drain` if its own count exceeds
the limit, even when its p95 passes. The stage also checks the aggregate
rejection count, finalized fraction, and backlog. A backlog that only exceeds
the limit in aggregate fails the stage without assigning the failure to a cycle.
