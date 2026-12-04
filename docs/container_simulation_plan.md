# Container simulation plan

The simulator now lives in [simulations/](../simulations/README.md). This plan describes the original layout and engine options. See the simulator guide for the current Docker CLI commands.

Build a private Rustaxa network from the checked-out revision. Use the same release validator image and network definition for demonstrations, load tests, and integration tests. The first release should support Docker and rootless Podman on Linux. The target platforms are linux/amd64 (64-bit x86) and linux/arm64. The commands and paths below describe the proposed interface.

## Start from the local network launcher

The [local network launcher](../simulations/README.md) already creates validator wallets, builds a private genesis, funds a faucet, starts RPC nodes, and sends transfers. Its peer addresses use loopback because the processes share a host. In a container, loopback addresses refer to that container alone.

Extract the part that prepares operator files so the host launcher and container setup can use the same genesis and wallet rules. Supply peer addresses, listener settings, data paths, and the validator command from the caller. Test the existing host launcher after this change. Use the [release build](building.md) and [five-validator black-box cases](../crates/rustaxa-blackbox/README.md) as references for the image and consensus checks.

## Images and topology

- Add a multi-stage Dockerfile. Build with the repository toolchain and Cargo.lock on the target architecture. Install the native build dependencies in the build stage. Copy the release validator and required runtime libraries into a non-root runtime image. Check the executable and linked libraries inside each final image.
- Use a separate tools image for network preparation and workload generation. Include the same release validator for the operator config command. Keep workload CPU use measurable separately from validator CPU use.
- Generate a Compose project with one service per node. Give each run a unique project name, private network, and separate volume for each node. Give each validator its own signing and VRF keys. The default demo has one validator and one RPC node. The integration profile has five validators and one RPC node. Set validator count before genesis creation.
- Use validators as boot peers. Test whether the peer parser accepts Compose service names. If it requires IP addresses, allocate a private subnet per run and render the assigned addresses into the peer records. Expose HTTP RPC on a dynamically allocated host loopback port by default. Keep P2P traffic inside the project network and test RPC methods disabled by default.
- Prepare one genesis with the complete validator set and funded senders. Copy identical genesis bytes to every node. Record the chain ID and genesis digest before startup. Keep each wallet with its config and both databases across restarts. Reject a changed genesis or validator set when reusing state.

## Lifecycle and integration contract

Provide a repository command, available as `simulations/simulator`, with an explicit run ID and engine selection. Use Docker Compose with Docker and a tested Compose provider with Podman. Check the engine, provider, image platform, volume permissions, and available disk space before startup. Record the supported provider versions after qualification.

| Operation | Expected behavior |
| --- | --- |
| up | Prepare a fresh run or resume a matching run. Start nodes and wait with a deadline. Return success when nodes report the expected chain ID and a signed faucet transfer has a successful finalized receipt. Check that all validators agree on the block hash at its height. |
| status | Report per-node health and height. Emit machine-readable JSON with the run ID, chain ID, host RPC URL, internal RPC URL, network name, and artifact path. A host test uses the host URL. A container test joins the named network and uses the internal URL. |
| run | Execute a named workload against the selected run. Return a nonzero exit code on timeout, failed assertions, or unmet workload thresholds. |
| stop | Stop services and retain state. Support restarting a single validator to test recovery while its peers continue. |
| collect | Save resolved topology, revision, image digests, engine and platform versions, logs, receipt evidence, and workload results. Exclude private keys and signed transactions awaiting submission. |
| down | Remove only the selected project's containers and network. Require an explicit reset option to delete its data volumes. Keep collected evidence. |

Run readiness probes through public JSON-RPC. Report the last failing probe and node logs on timeout. Make startup and cleanup safe to retry after partial failure. In CI, collect evidence before teardown even when a test fails. On this devbox, store reports under `/home/devbox/artifacts/rustaxa/<run-id>/`.

## Scenarios

| Purpose | First scenario | Evidence of success |
| --- | --- | --- |
| Demo | Start the small network, send a funded transfer, and show its receipt and recipient balance. | A user can observe the balance change through the published RPC endpoint and retrieve the receipt after restart. |
| Integration | Start the five-validator profile, submit a transfer, restart one validator, then submit another transfer. | The restarted validator catches up. All validators return the same finalized block hashes and successful receipts for both transfers. Two independent projects can run this case concurrently. |
| Load and stress | Send signed transfers at a fixed rate for a specified duration, then repeat with increasing rates. Partition funded senders among workers and track each sender's nonce. Bound pending transactions and finalization wait time. | Report offered, accepted, rejected, finalized, and outstanding counts, finalized transactions per second, and median and p95 time from submission to finalization. Report generator saturation and node CPU, memory, and disk use alongside results. |

Use a workload seed to reproduce the transfer sequence. Record duration, warm-up, sender count, rates, resource limits, and host details for each run. Compare performance on equivalent native hardware. Let the caller set pass thresholds for a load run. For a stress run, report the first rate that exceeds a threshold and whether pending transactions clear after submission stops.

## Delivery and qualification

1. **Container startup.** Build the image locally and start the demo profile on this x86-64 devbox. Rootless Podman 5.4.2 reports amd64 here. The Compose provider check failed because no provider was installed. Provision a provider through the devbox image or Ansible, then test container networking, rootless volume writes, a finalized transfer, and stop/resume.
2. **Demo and integration interface.** Add the lifecycle commands, JSON output, and demo instructions. Run the integration scenario from an external test process. Exercise concurrent projects, readiness timeout, partial startup cleanup, and deliberate state mismatch.
3. **Cross-platform release.** Build the same revision for amd64 and arm64. Run the demo and restart checks on native machines for each architecture with Docker and rootless Podman. Verify image selection from a two-platform manifest and record engine/provider versions and results. An emulated build can provide early feedback. Native runs qualify the platform.
4. **Load qualification.** Add constant-rate and stepped-rate workloads. Run a short bounded workload in integration CI and keep longer stress runs opt-in. Save a baseline report for each native test host. Run repository checks when implementation changes land.

The first implementation milestone is a fresh checkout that can build, start the demo, finalize a transfer, restart with the same state, and clean up through the documented interface.
