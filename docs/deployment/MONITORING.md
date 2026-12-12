# Rustaxa deployment monitoring

Use these examples to compare finalized history, test the client RPC route
and monitor the validator data volume. Replace placeholder targets and
confirm ownership before rollout. Use the deployment's change process for
services and alert routing. See [validator metrics](../METRICS.md) for
internal progress, voting and request counters.

| Job in the example | Where to collect | What it establishes |
| --- | --- | --- |
| `rustaxa` | Validator metrics listener | Local observations and collector freshness |
| `rustaxa-chain` | A monitor with direct access to the validator and an independent reference | Whether both endpoints agree at the same finalized height |
| `rustaxa-rpc` | A runner on the client network | Whether the client route returns a valid block number |
| `rustaxa-volume` | Host node exporter | Capacity and write latency for the selected storage layer |

## Configure the checks

1. Assign one stable `validator` and `network` label pair to each validator.
   Put the pair on its existing metrics target, its chain check, its external
   RPC check, and its volume target. Use one target per check and pair. The
   Prometheus `instance` label can differ across these targets.
2. Copy [the chain configuration](chain.example.json). Set the expected
   `chain_id` and Ethereum block-zero `genesis_hash` from trusted network
   configuration or a known-good network record. Set the validator RPC URL
   and an independently operated full-history reference URL with the same
   FinalChain RPC semantics. Confirm ownership and the reference's
   ability to serve the comparison height. Use the direct validator endpoint
   so a load balancer cannot swap it for another node.
3. Copy [the RPC configuration](rpc.example.json) to a runner in the client
   network, outside the validator host. Use the actual client-facing HTTPS
   scheme, DNS name, port and RPC path. Preserve the client network's proxy
   policy, DNS resolver, routing and trust store. Certificate verification is
   enabled and the probe follows no redirects.
4. Run the check with Python 3 and curl 8.4 or later. Start one process per
   configuration. Each `GET /metrics` runs the configured check, so a scrape
   always describes that attempt. The chain deadline defaults to 12 seconds
   and the external RPC deadline to 5 seconds. The example allows 15 and
   8 seconds respectively for the scrapes. Keep each scrape timeout above
   the corresponding probe deadline.

   ```sh
   python3 docs/deployment/probe.py --port 9821 --config /etc/rustaxa-monitor/chain.json
   python3 docs/deployment/probe.py --port 9822 --config /etc/rustaxa-monitor/rpc.json
   ```

   The listener binds to loopback by default. Scrape locally, or set
   `--listen` to a private interface reachable only by the scraper. Each
   process serializes scrapes. Keep it off the public RPC path. For
   authentication, set `"header_file": "/run/secrets/rpc-headers"` on the
   endpoint. Use a file readable only by the monitor account, with one HTTP
   header per line. Use verified HTTPS on authenticated links. Keep secrets
   out of URLs, command arguments and captured traffic. The monitor logs
   bounded reasons and never records request headers, URLs or reply bodies.
5. Copy the relevant jobs and rule file from
   [the Prometheus example](prometheus.example.yml). Keep the existing
   validator scrape and host exporter. Use the additional volume job to
   select the verified filesystem and disk metrics. If your validator job has a
   different name, update the job selector in the
   [commit latency rule](rustaxa.rules.yml). Use the
   [verification steps](#verify-before-enabling-alerts) before rollout. Start with the configured 30-second evaluation interval.

## Find and confirm the data volume

Set these shell variables on the validator host before running the checks.

- `pid` is the running `rustaxad` process ID from the service or container manager.
- `configured_data_dir` is the validator data path from its service settings or configuration.
- `host_data_dir` is the absolute host path to that same directory. For a
  container, use the bind source or named volume mountpoint and include any
  subdirectory below the mount.

A container image directory or its overlay
root does not identify a persistent data volume.

Resolve the path and symlinks from the validator's working directory in its
mount namespace. The example uses the service image's `realpath` command.
If it has no such command, resolve the
path with its container tools and inspect its `/proc/PID/mountinfo` from the
host. Use the most specific mount containing the resolved directory.

```sh
data_path=$(sudo nsenter --target "$pid" --mount --root --wd -- realpath -- "$configured_data_dir")
sudo findmnt --task "$pid" --nocanonicalize --target "$data_path" -o TARGET,SOURCE,FSTYPE,MAJ:MIN,FSROOT
findmnt --target "$host_data_dir" -o TARGET,SOURCE,FSTYPE,MAJ:MIN,FSROOT
sudo stat -Lc '%Hd:%Ld %i %n' "/proc/$pid/root$data_path" "$host_data_dir"
```

Use the same directory through both paths. Check that the device number and
inode agree for a bind mount. For a service without a separate mount
namespace, the host path is normally the configured data path. Use
`lsblk -s -o NAME,KNAME,TYPE,MAJ:MIN,PKNAME,MOUNTPOINTS` to trace partitions,
device mapper, RAID and parent devices. Confirm the node exporter reads host
mounts and disk statistics, including its rootfs setting if containerized.

Query the existing exporter target in Prometheus. Check that exactly one
series for each filesystem metric has the same `device`, `mountpoint`
and `fstype`. Use the exporter's literal labels in `volume_device`,
`volume_mountpoint`, and `volume_fstype`. The mount path can differ from the
path inside the container. The source from `findmnt` can include a bind
subdirectory in brackets. Use the base device label exported by node
exporter. Confirm the block-layer `device` on both disk series before
setting `io_device`.

```promql
node_filesystem_avail_bytes{instance="HOST_EXPORTER",mountpoint="HOST_MOUNT"}
node_filesystem_files_free{instance="HOST_EXPORTER",mountpoint="HOST_MOUNT"}
node_disk_writes_completed_total{instance="HOST_EXPORTER",device="KERNEL_DEVICE"}
node_disk_write_time_seconds_total{instance="HOST_EXPORTER",device="KERNEL_DEVICE"}
```

Record the namespace and host paths, mount tuple, major and minor device
numbers, selected I/O layer and shared users. Some node exporter versions
exclude partitions by default. A verified parent-device series is usable
with weaker attribution. Changing the production collector filter is a
deployment action. Choose one exported layer so that a write is counted
once. Device-mapper, RAID, cloud volumes and shared filesystems can include
activity from other services. For a remote filesystem or a device layer
with no Linux disk counters, use its platform exporter and adapt the
I/O rule to that metric before enabling it. For quota-limited storage, the
filesystem-wide value can overstate available space. Use the deployment's
quota-backed metric instead of the shared capacity series.

## On-call checks

Check `up` first. A value of zero means Prometheus could not scrape the
target. A successful scrape can still report a failed check.

### Compare finalized history

Exactly one `rustaxa_monitor_chain_outcome` series has value 1 per scrape.

| Outcome | Interpretation and next step |
| --- | --- |
| `agreement` | Both hashes match. Check lag separately to see whether the validator has caught up. |
| `mismatch` | Both hashes stayed different on a second read at the same height. Recheck the logged height, endpoint identities and both hashes independently. |
| `unavailable` | The comparison could not finish. Check the logged stage and reason for identity errors, missing history, timeouts or unstable replies. Two nodes at genesis have no post-genesis block to compare. |

The chain check uses `eth_chainId`, then `eth_getBlockByNumber("0x0", false)`
for each endpoint. Rustaxa's `eth_blockNumber` reads the latest **finalized
Ethereum FinalChain** block number. It has no pending-head interpretation.
The check takes the lower of the two finalized heads and requests
`eth_getBlockByNumber` with that exact numeric height on both endpoints. It
checks the returned number and compares the 32-byte Ethereum header hashes.
The block tags `latest`, `finalized` and `pending` currently resolve to
the same tip in Rustaxa. The explicit number keeps the comparison fixed
while heads advance. Ethereum header hashes and PBFT hashes are distinct
identities. The heights and hashes in the diagnostic log never become
Prometheus labels. The lag gauge
`rustaxa_monitor_chain_lag_blocks` is the reference height minus the
validator height, floored at zero. It can be present even when a later
hash lookup fails. Read `rustaxa_monitor_chain_height` for the compared
height on agreement or mismatch.

### Check the client route

If `rustaxa_monitor_rpc_success == 0`, check the failure reason, DNS, TLS
trust and proxy route from the client runner. The duration gauge
`rustaxa_monitor_rpc_duration_seconds` includes connection and response time.

The outside RPC check uses `eth_blockNumber` with a fixed string request ID.
It requires HTTP 200, JSON-RPC `2.0`, the same ID, a valid nonnegative
hexadecimal block number, and an envelope without an `error` member.
A zero result is valid. Use the validator's RPC HTTP metrics to correlate
with the outside check.

```promql
rustaxa_listener_accept_available{service="rpc",transport="http"}
rustaxa_api_requests_in_flight{service="rpc",transport="http"}
increase(rustaxa_api_requests_unfinished_total{service="rpc",transport="http"}[5m])
increase(rustaxa_api_requests_total{service="rpc",transport="http",outcome="rpc_error"}[5m])
```

### Provisional storage thresholds

For missing samples, recheck the mount, exporter labels and disk mapping.
For high latency, check recent compaction and backup activity before
attributing the delay to the validator.

- **Bytes** — The example keeps the larger of 5% of the filesystem or 10 GiB
  free. It also alerts if a 6-hour negative trend projects below that reserve
  within 48 hours. The forecast requires 600 samples at a 30-second rule
  interval. The alert fires after 15 minutes with either condition true.
  Measure at least one representative week of net growth and
  the peak temporary space needed for catch-up, compaction and recovery.
  Set the reserve to that working space plus growth over the time it takes
  the team to respond. Set the forecast horizon to the deployment's expansion
  lead time plus its response margin.
- **Inodes** — The example alerts below 5% free for 15 minutes on filesystems
  with a reported inode pool. Track the free-inode slope and use the expected
  inode consumption during the response window when replacing this threshold.
- **I/O** — The example alerts when five-minute mean write latency is above
  25 ms at one or more writes per second for 15 minutes. Calibrate using
  healthy device latency during ordinary work and catch-up, and the
  validator's observed commit objective. Use `rustaxa:data_write_latency_seconds`
  beside `rustaxa:commit_p95_seconds` and
  `increase(rustaxa_storage_commit_duration_seconds_count[5m])`. A busy
  shared layer can degrade other services too. An idle disk has no mean
  latency sample.

## Verify before enabling alerts

Run from the repository root with Prometheus and `promtool` installed.
Replace the example paths with the Prometheus executable and a new
evidence directory. Also validate the rendered deployment configuration
after changing targets or labels.

```sh
promtool check config docs/deployment/prometheus.example.yml
promtool test rules tests/monitoring/rustaxa.rules.test.yml
python3 tests/monitoring/test_pipeline.py --prometheus /path/to/prometheus --evidence /path/to/new-evidence-dir
```

The test pipeline scrapes controlled endpoints with Prometheus. It covers
different heads with matching history, a confirmed mismatch, an unavailable
reference, HTTP 200 protocol errors, timeouts, and recovery. It sends the
valid request through a local TLS gateway to an upstream JSON-RPC fixture.
It also verifies that the volume scrape excludes unrelated mounts and
devices. Rule fixtures check pending, firing and recovery for capacity,
inodes, write latency, missing volume telemetry, chain and RPC alerts.

Before production alert routing, capture successful read-only chain and RPC
checks from both intended monitoring sites. Save the verified mount tuple and
exporter series, and record the derived production thresholds. Keep failure
injection on private fixtures. [Prometheus configuration reference](https://prometheus.io/docs/prometheus/latest/configuration/configuration/) ·
[Prometheus rule test reference](https://prometheus.io/docs/prometheus/latest/configuration/unit_testing_rules/)
