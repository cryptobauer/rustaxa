# Run a local validator network

The launcher generates a private chain, starts validators and RPC nodes, and can send test transactions from a funded faucet. Use a development machine. Generated profiles listen on all interfaces by default.

From the repository root, build the validator and install the launcher dependencies in a virtual environment.

```sh
just build
python3 -m venv ~/.venvs/rustaxa-local-net
~/.venvs/rustaxa-local-net/bin/pip install -r simulations/requirements.txt
~/.venvs/rustaxa-local-net/bin/python simulations/local-net start \
  --consensus-nodes 1 --rpc-nodes 1 target/release/rustaxad
```

The first consensus node serves HTTP RPC on port 7017. The first RPC node uses port 7117. From another terminal, query either node.

```sh
curl -sS http://127.0.0.1:7117 -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"eth_chainId","params":[]}'
```

Press Ctrl-C in the launcher terminal to stop the network. Run the same command from the same directory to reuse its wallets, genesis, settings, and databases under `local-net-data/`. You can add RPC nodes on restart. To create a different validator set, start in a fresh directory and use absolute paths for the launcher and validator.

Use `--tps 1` to send one faucet transfer per second, or `--enable-test-rpc` to enable the test methods. Both options are off by default.

## Run a container simulation

Use Docker with Compose v2 or rootless Podman with a Compose provider on Linux
amd64 or arm64. Install Podman, Netavark, Aardvark DNS, and a Compose provider
through your host setup. On a development machine you can select a user-installed
provider with `PODMAN_COMPOSE_PROVIDER`. The amd64 qualification used
Podman 5.4.2 with podman-compose 1.5.0.

```sh
simulations/sim --engine podman build
simulations/sim --engine podman --run-id demo up
simulations/sim --engine podman --run-id demo status
simulations/sim --engine podman --run-id demo stop
simulations/sim --engine podman --run-id demo up
simulations/sim --engine podman --run-id demo collect
simulations/sim --engine podman --run-id demo down
```

The first build compiles the validator and its native dependencies. It creates a
validator image and a tools image on the host architecture. The demo starts one
validator and one RPC node. Each successful `up` reports the finalized transfer identifiers and the
recipient's balance before and after.
Reuse the run ID to keep the same state. Use `down --reset` to delete the
selected run's operator files and databases after collecting evidence.

State goes under `${XDG_STATE_HOME:-$HOME/.local/state}/rustaxa/sim`. Evidence
goes under `$HOME/artifacts/rustaxa/<project>/`. The project name includes the
run ID and a hash of the resolved state directory. Projects with the same run
ID under different state directories have separate evidence. Use
`artifact_path` from `status` to find it. Older evidence stays at its original
path. Set `--state-dir` or `--artifacts` before the subcommand to select another
location. The resolved project state and artifact directories must be disjoint.
They cannot be the same directory or contain one another, including through
symbolic links. This keeps collected evidence safe during `down --reset`.
If an older run saved evidence inside its state directory, reset reports an
evidence file and leaves the run intact. Move the collected evidence files
or their dedicated report directory outside the project state directory.
Keep the wallet, genesis, node settings, and databases in place. Then retry
`down --reset` with the original run ID and state root.
To change the validator set, sender count, or
images, use a fresh run. The private subnet and node addresses stay stable
across restarts. If the subnet overlaps an existing engine network, use another
run ID. Use disposable simulation funds and keys.

### Load and stress

```sh
simulations/sim --engine podman --run-id bench up --profile integration --senders 8
simulations/sim --engine podman --run-id bench run load --rates 5 --duration 20 --warmup 5
simulations/sim --engine podman --run-id bench run stress --rates 5,10,20 --duration 20
simulations/sim --engine podman --run-id bench collect
simulations/sim --engine podman --run-id bench down --reset
```

Set `--seed` to reproduce the destination sequence with the same sender setup.
Use `--workers` and `--max-pending` to control generation and the pending
limit. For each stage, the report gives transaction counts, finalized TPS,
median and p95 finalization latency, generator saturation, and resource
samples. The workload returns a nonzero exit code if a threshold fails. Use
`--min-finalized-ratio`, `--max-rejected`, `--min-finalized-tps`, and
`--max-p95-seconds` to set the thresholds. The default ratio is 0.99 and the
default maximum rejected count is zero. Use `--timeout` before the command to
adjust readiness and finalization wait time. After an interrupted workload,
the next invocation waits for the finalized nonce to advance past each
recorded submission before it starts measuring. If the wait expires, check
the reported transaction receipt and retry when the nonce advances, or use
a fresh run ID. A local deadline that expires before the request starts counts
as `submission_not_sent` and leaves the nonce available for retry.

### External integration and qualification

Start with `up --profile integration` for five validators and one RPC node.
Read `host_rpc_url` from `status` on the host. For a container caller, join the
reported `network` and use `internal_rpc_url`. Use
`restart consensus-node-0` to restart a validator. Run `collect` before
`down` even if a test fails.

Run the external acceptance check on every engine and native architecture you
qualify. Select `--profile demo` for the small build, transfer, and restart
check. The integration check also runs two isolated projects, injects startup
and threshold failures, and exercises the bounded load and stress scenarios.
If the check fails, it collects evidence, removes its containers and networks,
and prints the retained state paths and resume commands. It deletes disposable
state after the entire check and teardown pass.

```sh
simulations/sim --engine podman build
simulations/check-sim --engine podman --profile integration
simulations/sim --engine docker build
simulations/check-sim --engine docker --profile integration
```

On native amd64 and arm64, use the same source revision and record the engine
and provider versions. With a published two-platform image pair, pull both
tags on the native host and run `check-sim` with `--validator-image` and
`--tools-image` set to those tags. Use `docker buildx imagetools inspect` or
`podman manifest inspect` on each tag to check for both Linux platforms. The
simulation checks that the selected local images match the host architecture.

## Run scenario definitions with pytest

Install the scenario dependencies in a Python environment and build a separate
image pair for catalog runs. The legacy CLI keeps its existing default tags.

```sh
python3 -m pip install -r simulations/requirements-dev.txt
simulations/sim --engine podman --validator-image localhost/rustaxa-sim-validator:scenarios --tools-image localhost/rustaxa-sim-tools:scenarios build
python3 -m pytest simulations/scenario_suite.py --collect-only -q
python3 -m pytest simulations/scenario_suite.py --sim-engine=podman -m load -k steady
python3 -m pytest 'simulations/scenario_suite.py::test_scenario[recovery/validator-restart]' --sim-engine=podman
RUSTAXA_SIM_ENGINE=podman just sim-integration
RUSTAXA_SIM_ENGINE=podman just sim-case recovery/validator-restart
RUSTAXA_SIM_ENGINE=podman just sim 'steady and not soak'
RUSTAXA_SIM_ENGINE=podman just sim-load
RUSTAXA_SIM_ENGINE=podman just sim-stress
```

Run the Docker qualification on a Linux host by using `--engine docker` for
the build and `--sim-engine=docker` for pytest. Device and engine versions
belong in the qualification report. Ordinary pytest discovery runs the
framework tests and skips this explicit scenario file. Neither collection
nor definition validation needs Docker or Podman. An empty selection returns
pytest exit code 5. Category recipes run every item in their category,
including the opt-in soak when explicitly selecting `sim-load`. Use
`sim-integration` for the demo, restart, and short steady workload.

For each selected item, pytest starts an isolated network and writes
`scenario-report.json` in the project's artifact directory. It collects
evidence before removing disposable state. A failed case retains its database,
genesis, and wallet files. Use the report's `state_path` and `resume_command`
to continue that run. Evidence and state must use disjoint locations.

Use `--sim-set NAME=JSON` to override a selected scenario parameter and
`--sim-set expect.NAME=JSON` to override a threshold. Supply a separate
option for each value. The report records the source digest and overrides.
Use a shorter window to check soak mechanics, and report its duration when
comparing results.

### Select a network demonstration or test

| Scenario ID | What a passing report shows |
| --- | --- |
| `demo/payment-inclusion` | The finalized block contains the payment at the reported transaction index. Its value matches the change in the recipient’s balance. |
| `load/two-sender-transfers` | Two funded accounts submit at a combined two transfers per second for a 20-second measurement. The report checks finalization, rejection, and backlog after drain. |
| `recovery/rpc-node-outage` | A validator accepts a transfer while the RPC node is stopped. After restart, all nodes agree on the receipt and its block. |

Run one case with `RUSTAXA_SIM_ENGINE=podman just sim-case demo/payment-inclusion`. Substitute another scenario ID to select it.

### Add a parameter-only scenario

Copy `simulations/scenarios/load/steady-transfers.json` to
`simulations/scenarios/load/steady-three-tps.json`. Change its purpose and
set `parameters.rates_tps` to `[3]`. The setup is the integration profile.
The action is sustained signed transfers. The outcome is the configured
receipt fraction and a cleared backlog. Run it by exact ID.

```sh
python3 -m pytest 'simulations/scenario_suite.py::test_scenario[load/steady-three-tps]' --sim-engine=podman
```

The new file is automatically selected by `-m load` and
`just sim steady-three-tps`. It needs no Python registry entry or just recipe.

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
RUSTAXA_SIM_ENGINE=podman just sim-case load/sustained-transfer-capacity
RUSTAXA_SIM_ENGINE=podman just sim-case stress/repeated-burst-recovery
```

The sustained case offers 8 TPS with a 12-second warmup and a 45-second
measurement. It requires at least 6.5 finalized TPS during measurement, a
submission-cohort p95 of at most 10 seconds, at least 99 percent successful
finalization, zero rejections, and zero remaining transfers after drain.
These are host-specific targets calibrated with the Linux amd64 rootless
Podman test network.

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
