# Run a local validator network

The launcher generates a private chain, starts validators and RPC nodes, and can send test transactions from a funded faucet. Use a development machine. Generated profiles listen on all interfaces by default.

From the repository root, build the validator and install the launcher dependencies in a virtual environment.

```sh
just build
python3 -m venv ~/.venvs/rustaxa-local-net
~/.venvs/rustaxa-local-net/bin/pip install -r scripts/local-net/requirements.txt
~/.venvs/rustaxa-local-net/bin/python scripts/local-net/local-net start \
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
scripts/local-net/sim --engine podman build
scripts/local-net/sim --engine podman --run-id demo up
scripts/local-net/sim --engine podman --run-id demo status
scripts/local-net/sim --engine podman --run-id demo stop
scripts/local-net/sim --engine podman --run-id demo up
scripts/local-net/sim --engine podman --run-id demo collect
scripts/local-net/sim --engine podman --run-id demo down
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
scripts/local-net/sim --engine podman --run-id bench up --profile integration --senders 8
scripts/local-net/sim --engine podman --run-id bench run load --rates 5 --duration 20 --warmup 5
scripts/local-net/sim --engine podman --run-id bench run stress --rates 5,10,20 --duration 20
scripts/local-net/sim --engine podman --run-id bench collect
scripts/local-net/sim --engine podman --run-id bench down --reset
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
scripts/local-net/sim --engine podman build
scripts/local-net/check-sim --engine podman --profile integration
scripts/local-net/sim --engine docker build
scripts/local-net/check-sim --engine docker --profile integration
```

On native amd64 and arm64, use the same source revision and record the engine
and provider versions. With a published two-platform image pair, pull both
tags on the native host and run `check-sim` with `--validator-image` and
`--tools-image` set to those tags. Use `docker buildx imagetools inspect` or
`podman manifest inspect` on each tag to check for both Linux platforms. The
simulation checks that the selected local images match the host architecture.
