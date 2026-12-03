# Operator logging

The validator sends console logs to stderr. Its standard profile shows Rustaxa
events at INFO and dependency events at WARN. Generated configurations also
write the same records to rotating files under `<data-dir>/logs`. The
`network` and `debug` profiles are available but disabled by default.

Set `format = "compact"` for readable text or `format = "json"` for
newline-delimited JSON. Set the format on each output. All enabled profiles
that write to the same file pattern or to stderr must use the same format.
The timestamp is UTC in both formats. A JSON record has a stable `target`
and contains structured values under `fields`.

```json
{"timestamp":"2026-12-01T17:24:08.000000Z","level":"INFO","target":"rustaxa::sync","fields":{"event":"sync_completed","message":"Caught up with peer","start_period":14200,"finalized_period":14320,"elapsed_ms":8400}}
```

Use `target` and `fields.event` to select operational records. Periods,
counts, and fields such as `elapsed_ms` are numbers. Dependency records may
have different fields. Messages can change.

`validator_ready` follows storage recovery, consensus initialization, and
the configured listener binds. A failed optional listener produces
`validator_started_degraded`. The validator reports `finalization_progress`
every 60 seconds. During catch-up it includes the peer target period.
When the status sample is available, it includes the current PBFT period,
round, and step. Use the PBFT snapshot and vote outcome metrics to compare
verified support for a single value with the applicable threshold. See the
[validator metrics guide](validator_metrics.md#pbft-round-diagnosis).
After the first advance it reports `time_since_advance_ms`. Until then,
`time_since_advance_lower_bound_ms` reports how long this process has
observed the restored period.

## Filters and reload

A profile's `verbosity` sets its threshold. A `channels` entry selects the
named target and targets below it. For example, `rustaxa` matches
`rustaxa::network`. The most specific matching target sets the threshold.
Use `OFF`, `ERROR`, `WARN`, `INFO`, `DEBUG`, or `TRACE`.

Enable extra profiles with `--log-configurations network debug`. Use
`--log-channels-append rustaxa::rpc:DEBUG` to add or change a filter in the
first profile. Use `--log-channels` to replace the first profile's target
filters. The validator reapplies CLI overrides when it reloads logging.
The config command and `--overwrite-config` still save these explicit
overrides.

The validator checks its configuration file every second. Write the update
to a temporary file and rename it over the active file. The validator opens
all replacement sinks before applying the edit. If validation or a file
open fails, the current filters and sinks continue to operate. Check stderr
for `log_reload_failed` and `log_reload_recovered`. If startup cannot open the configured outputs, the
validator reports the error on stderr. Fatal supervisor failures use stderr
even when the filters suppress their normal output.

A bounded queue keeps file and stderr writes off validator workers. If the
queue fills, new records drop. The output worker reports how many it dropped
in `log_records_dropped` when it can write again. Check
`log_write_failed` and `log_write_recovered` for individual sinks. Shutdown
drains the queue.

## Files and retention

`logging.log_path` defaults to the `logs` directory under the data directory.
A relative `file_name` is relative to `log_path`. The validator retains
existing filename patterns, including local date and time fields and counters
such as `%5N`. The preset rotates at 10,000,000 bytes or local midnight,
whichever comes first. The active file may exceed the size limit by one
record. `time_based_rotation` is local hour, minute, and second.

The preset sets `max_size` to 1,000,000,000 bytes for closed matching files.
An active file is excluded. On rotation or shutdown the validator removes
older matching archives as needed. It keeps newly archived files from that
operation. When profiles share one file, a record writes once and uses the
earliest rotation trigger. Distinct filename patterns must resolve to different
active paths, including at rotation.

## Migrate a legacy logging configuration

- Replace the old format template on every console and file output with
  `compact` or `json`. Use a new file pattern when you change a file's format.
- Replace `WARNING` with `WARN` and `SILENT` with `OFF`.
- Replace the `SUMMARY` channel with the `rustaxa` target at INFO. Use a
  specific target to narrow the output.

| Previous use | Target |
| --- | --- |
| Lifecycle and readiness | `rustaxa::validator` |
| Peer connections and discovery | `rustaxa::network` |
| PBFT catch-up and retries | `rustaxa::sync` |
| Finalization progress | `rustaxa::consensus` |
| Restore and durable writes | `rustaxa::storage` |
| HTTP and WebSocket RPC | `rustaxa::rpc` |
| GraphQL | `rustaxa::graphql` |
| Metrics listener | `rustaxa::metrics` |
| Logging reload and queue notices | `rustaxa::logging` |
| Bootnode | `rustaxa::bootnode` |

Update any parser that uses legacy message text, thread IDs, channel
names, or severity fields. Read console records from stderr. Shell
commands and scripts can still read CLI results such as versions and bootnode
enode URLs from stdout.

## Bootnode

The bootnode sends logs to stderr and accepts `--log-format compact` or
`--log-format json`. Set `-v` to 0 for ERROR, 1 for WARN, 2 for INFO, 3 for
DEBUG, or 4 for TRACE. It uses its CLI settings at startup.

## Startup peers and listener accepts

A validator that expects peers emits one
`no_usable_peers_at_startup` warning after 30 seconds without a usable peer.
The warning includes elapsed time and connection-stage counts. Use the
counts to distinguish discovery with no TCP attempts from failed dialing
or authentication. Configured remote boot or priority peers arm the warning.
When the validator seeks optional peers, a valid restored cache entry or a
new discovery dial candidate also arms it. An isolated node with none of
these peers stays quiet. The existing `first_usable_peer`
event records the late first peer, with `startup_grace_expired=true` if
that peer arrived after the grace period. Log filters control which
records reach the sink. Later peer loss and recovery use
`all_peers_lost` and `peers_recovered`.

When an HTTP or WebSocket listener keeps failing to accept connections,
`listener_accept_stalled` reports one warning after five seconds. The
first successful accept after a warning emits `listener_accept_recovered`.
The records identify the service and transport. Metrics record individual
failures, including transients that finish before the warning threshold.
