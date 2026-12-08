# Validator metrics

The validator serves Prometheus text at `GET /metrics` on its configured Prometheus listener. The listener works with public RPC disabled and supports gzip. Configure Prometheus to attach instance, deployment, and network labels to the scrape target.

Use `up` for scrape reachability. A successful scrape shows that the HTTP listener can respond. Check collector freshness before interpreting sampled values. Metrics collection runs independently of log filters.

## Progress and participation

New families use the `rustaxa_` prefix. The tables omit that prefix. The series count is the maximum per validator, including every label combination and histogram sample. Counters and histograms start at zero and reset on process start. A successful sample with a known zero publishes zero. Sampled gauges are absent before the first valid sample. Failed reads retain the last good value and its timestamp unless the table gives a different rule.

| Family | Type and maximum series | Owner and meaning |
| --- | --- | --- |
| `collector_last_success_timestamp_seconds` | Gauge, 9 | Unix time of the most recent successful read. Sampler label `collector` is one of `network`, `consensus`, `vote_weight`, `pool`, `dag`, `sync`, `packet_queue`, `finalized_detail`, or `pbft_quorum`. The detail sample requires a matching block identity and a complete block read. |
| `collector_errors_total` | Counter, 9 | Failed read attempts. It uses the same collector labels. A missing or mismatched block counts as one failed detail read. A storage read error leaves the detail sample pending for retry. |
| `finalized_period` | Gauge, 1 | Durable PBFT period from startup recovery and the validated commit observer. Available when the endpoint starts. |
| `finalization_advances_total` | Counter, 1 | Strict advances of the durable head observed by the validator after startup. Duplicate and older observations are excluded. |
| `finalization_last_advance_timestamp_seconds` | Gauge, 1 | Local Unix time of the last observed durable advance. Absent until the first new durable head after startup. |
| `sync_active` | Gauge, 1 | Native PBFT catch-up state as 0 or 1. A failed read retains the last value. Check the `sync` collector to determine its age. |
| `sync_target_period` | Gauge, 1 | Latest finalized PBFT period advertised by the active ready source when available, otherwise the highest finalized period advertised by a ready peer. The value becomes absent when the validator loses the last usable advertisement. Peer membership updates can clear this value while the native sync read fails. The target is peer-relative. |
| `sync_queue_periods` | Gauge, 1 | Processable PBFT period entries in the native consensus sync queue. An uncertified tail waiting for certificate votes is excluded. |
| `packet_queue_depth` | Gauge, 1 | Packets waiting across the socket scheduler's lanes. If the worker stops, this sample ages. |
| `packet_queue_limit` | Gauge, 1 | Scheduler packet threshold. The existing pressure test applies when depth exceeds this value. |
| `validator_vote_weight_known` | Gauge, 1 | Whether finalized-state eligibility for the configured wallets is known. A valid diagnostic read with unavailable weight gives 0. A known ineligible validator gives 1 here and 0 in legacy `pbft_votes_count`. |
| `network_eligible_vote_weight` | Gauge, 1 | Total eligible vote weight at the finalized PBFT head. Absent when the weight is unavailable. |
| `validator_votes_total` | Counter, 4 | Newly generated local PBFT votes accepted and durably inserted. `kind` is `propose`, `soft`, `cert`, or `next`. Inbound votes, duplicates, retained votes on recovery, and transport rebroadcasts are excluded. |
| `validator_last_vote_timestamp_seconds` | Gauge, 1 | Local Unix time of the last vote counted by `validator_votes_total`. Absent until that boundary is reached in this process. |
| `validator_pbft_blocks_proposed_total` | Counter, 1 | Newly created local PBFT blocks published through the local proposal owner. Retained or remote proposals are excluded. |
| `validator_signing_failures_total` | Counter, 2 | Failed requests completed by the production signer. `kind` is `digest` or `vrf`. Each call is one request, even if the caller attempts to sign again later. A transport retry of a retained signature does not call the signer. |

## Sync, DAG, pool, and storage

Duration histograms use monotonic elapsed time in seconds. Each label combination has 8 finite inclusive buckets at 0.001, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, and 1 second. The infinity bucket, count, and sum bring the total to 11 series per combination.

| Family | Type and maximum series | Owner and meaning |
| --- | --- | --- |
| `sync_batches_total` | Counter, 8 | Terminal results from the PBFT sync request owner. `outcome` is `queued`, `completed`, `rejected`, `ingress_failed`, `transport_failed`, `timed_out`, `disconnected`, or `retry_exhausted`. A queued result means the owner can request the next batch after queueing the current one. Use the durable head to assess commit progress. |
| `sync_retries_total` | Counter, 2 | Native owner accepted a due sync continuation retry. `reason` is `finalization_queue_not_empty` or `finalization_queue_backlog`. Timer polls before a deadline and stale continuations are excluded. |
| `sync_batch_duration_seconds` | Histogram, 11 | Time from starting a sync request through its terminal outcome, including the time it remains open while waiting to retry. |
| `dag_vertices`, `dag_max_level`, `dag_non_finalized_levels` | Gauge, 1 each | Live graph vertex count, highest level, and count of non-empty non-finalized levels. The DAG owner reads these values without walking vertices or edges. |
| `dag_proposals_total` | Counter, 4 | Local attempts that reached VDF start. `outcome` is `accepted`, `rejected`, `cancelled`, or `failed`. Accepted means the DAG owner committed the new block. Idle and skipped ticks are excluded. |
| `pool_non_finalized_transactions` | Gauge, 1 | Non-finalized transactions known to the pool. |
| `pool_non_proposable_over_limit` | Gauge, 1 | Current pool pressure state as 0 or 1. |
| `pool_evictions_total` | Counter, 2 | Pending pool entries removed by admission pressure (`reason="overflow"`) or by a durably applied finalized account nonce (`reason="stale_nonce"`). A retained recent-drop flag never increases this count. |
| `period_execution_duration_seconds` | Histogram, 11 | Execution owner prepares and seals one successful period transition. Includes prepared work even if a later publication attempt fails. Failed preparations are excluded. |
| `storage_commit_duration_seconds` | Histogram, 11 | Publication duration for successful calls and non-stale failures. Stale scheduled work is excluded. |
| `storage_commits_total` | Counter, 3 | Publication call results with `outcome` equal to `committed`, `failed`, or `stale`. A failed call may follow a durable write that becomes visible during recovery. A stale schedule rejected before publication is outside this denominator. |
| `storage_recovery_duration_seconds` | Gauge, 1 | Elapsed time to open and recover the validator stores on this successful startup. |
| `storage_recovery_restored_period` | Gauge, 1 | Durable PBFT period after startup recovery. Fixed until the next restart. |

## Public service and logging

Public delivery counters and histograms use a fixed set of series. A zero for a disabled listener means no observed requests or exits. Pending count, oldest age, and active sessions start at zero. Listener configuration determines which service is expected to receive requests.

| Family | Type and maximum series | Owner and meaning |
| --- | --- | --- |
| `api_requests_total` | Counter, 10 | One completed reply per HTTP request or WebSocket request message. RPC HTTP supports `success`, `client_error`, `server_error`, and `rpc_error`. RPC WebSocket supports `success` and `rpc_error`. GraphQL HTTP supports `success`, `client_error`, `server_error`, and `graphql_error`. Labels are `service`, `transport`, and `outcome`. A protocol error can occur in an HTTP 200 reply. |
| `api_request_duration_seconds` | Histogram, 33 | HTTP header receipt or complete WebSocket request message through reply flush or send. Labels are `service,transport` with pairs `rpc,http`, `rpc,websocket`, and `graphql,http`. One batch is one request. Excludes scrapes, WebSocket handshakes, control frames, and subscription notifications. |
| `jsonrpc_reply_items_total` | Counter, 4 | Emitted JSON-RPC reply items per completed reply. `transport` is `http` or `websocket`. `outcome` is `success` or `error`. Parse errors represented by an error envelope count as one error item. A malformed WebSocket request that receives an empty reply has zero items. |
| `rpc_observation_pending` | Gauge, 1 | Queue backlog including the in-flight or retained failed head. |
| `rpc_observation_oldest_age_seconds` | Gauge, 1 | Time since enqueue of the oldest observation, including the head. Returns to zero after drain. |
| `rpc_observation_delivery_retries_total` | Counter, 1 | New attempt to deliver the retained failed head. Initial attempts are excluded. |
| `websocket_active_sessions` | Gauge, 1 | Upgraded JSON-RPC sessions with active delivery. |
| `websocket_lag_disconnects_total` | Counter, 1 | Confirmed subscriber lag cancellations. Normal shutdown and cancellation-sender closure are excluded. |
| `service_worker_exits_total` | Counter, 10 | Ten valid combinations of `service`, `transport`, `worker`, and `outcome`. RPC HTTP, RPC WebSocket, GraphQL HTTP, and metrics HTTP use `worker="accept"`. The metrics sampler uses `transport="none",worker="sampler"`. Outcomes are `expected` and `unexpected`. Process loss is visible through `up`. |
| `log_records_dropped_total` | Counter, 1 | Records rejected by a full logging output queue. Reporting an interval in logs leaves this lifetime counter intact. |

These original families, including the eight original collector labels, cover at most 156 series per validator. The follow-up adds at most 85 series per validator, including two series for the `pbft_quorum` collector. They exclude legacy request histograms, which retain their existing transport, IP, and raw method labels and overflow behavior. Legacy PBFT block detail is sampled separately and can skip intermediate blocks. It retains the header timestamp and transaction count semantics.

## Dashboard queries

- **Collector age** — `time() - rustaxa_collector_last_success_timestamp_seconds{collector="consensus"}`. Check for absent timestamps after a startup grace period. A rising age with `up == 1` indicates a stale source or sampler.
- **Peer-relative lag** — `clamp_min(rustaxa_sync_target_period - rustaxa_finalized_period, 0)`. Show absent targets as unknown. A lag of zero means the known advertised period has been reached.
- **Durable progress** — `rustaxa_finalized_period` with `pbft_round`, `pbft_step`, and `network_peers_count`. A flat head during fresh sampling warrants investigation when a peer target is ahead or other validators continue to advance.
- **Local participation** — `sum by (job, instance) (increase(rustaxa_validator_votes_total[10m]))`. Pair zero new votes with `rustaxa_validator_vote_weight_known == 1` and `pbft_votes_count > 0`. Use the sync state and other validators to assess whether there was a voting opportunity.
- **Commit latency** — `histogram_quantile(0.95, sum by (job, instance, le) (rate(rustaxa_storage_commit_duration_seconds_bucket[5m])))`. Check the observation count and execution latency before interpreting a percentile.

## PBFT round diagnosis

Use the diagnostic snapshot to examine a connected, eligible validator with a flat durable head. The period, round, step, phase, and vote weights come from one read of the PBFT state. Use these identity gauges with the quorum rows instead of joining to legacy PBFT gauges from another sample.

| Family | Type and maximum series | Meaning |
| --- | --- | --- |
| `rustaxa_pbft_snapshot_period`, `rustaxa_pbft_snapshot_round`, `rustaxa_pbft_snapshot_step` | Gauge, 1 each | The snapshot identity. Period, round, and step are values. |
| `rustaxa_pbft_snapshot_phase` | Gauge, 6 possible | Current phase has value 1. The phase label is `value_proposal`, `filter`, `certify`, `finish`, `finish_polling`, or `unknown`. A scrape includes one phase. |
| `rustaxa_pbft_quorum_max_verified_weight` | Gauge, 4 | Largest verified vote weight for a single eligible value. `kind` is `soft`, `cert`, `next_value`, or `next_null`. Soft and cert show non-null candidates. Zero means the selected lane has no verified support. |
| `rustaxa_pbft_quorum_threshold` | Gauge, 4 | Minimum quorum weight for the same `kind`. Equality meets the threshold. A threshold is absent until the protocol has a cached threshold for that vote family and period. |
| `rustaxa_pbft_quorum_marker` | Gauge, 4 possible | The recorded soft or cert quorum has value 1. The labels are `kind=soft\|cert` and `value=candidate\|null`. A marker is absent until it is recorded. |
| `rustaxa_pbft_next_step_threshold` | Gauge, 1 | Weight required by the next-vote step advancement marker. This threshold is distinct from a next-vote quorum. |
| `rustaxa_pbft_network_next_step` | Gauge, 1 | Highest recorded next-vote step marker in the current round. Absent until the verified votes produce a marker. |
| `rustaxa_pbft_next_round_target`, `rustaxa_pbft_next_round_source_round`, `rustaxa_pbft_next_round_source_step` | Gauge, 1 each | Target round and the source round and step of the verified quorum selected by the round advancement rule. Absent until a quorum can advance the round. |
| `rustaxa_pbft_next_round_source` | Gauge, 2 possible | Selected quorum value kind has value 1. The kind is `next_value` or `next_null`. A scrape includes one kind when a quorum can advance the round. |
| `rustaxa_validator_vote_selections_total` | Counter, 20 | One completed local eligibility or sortition decision for a wallet. `kind` is `propose`, `soft`, `cert`, or `next`. Outcomes are `selected`, `zero_weight`, `zero_stake`, `zero_total`, and `unavailable`. |
| `rustaxa_validator_vote_handoffs_total` | Counter, 6 | Local transport attempts by `source` and `outcome`. Source is `new`, `retained`, or `scheduled`. Outcome is `accepted` or `failed`. |

Value proposal chooses a leader and has no summed-weight quorum. The soft and certificate rows show their fixed vote steps, 2 and 3, in the current round. Certify uses soft quorum to decide whether to sign a certificate vote. Certificate votes supply quorum evidence for finalization. The marker shows what verified votes established, including a null value. A non-null marker still requires an available, valid proposal before certification or finalization can continue. The next weight rows are present at next-vote steps. They show support at the local snapshot step, with separate rows for the null protocol value and the strongest individual non-null candidate. Keep the two weights separate. The quorum threshold called `2t+1` is `floor(2 * sortition_threshold / 3) + 1`. The next-step marker called `t+1` uses half that weight rounded up, on a single value. For advancement, check the recorded network step and next-round target. A retained marker can come from a different step or a higher round even when local step support is zero. The round target reports the selected vote evidence. The cursor still shows the current round until the advance takes effect.

The round rows are absent before a successful read and disappear on a failed read. Check `rustaxa_collector_errors_total{collector="pbft_quorum"}` and the corresponding last-success timestamp. A new period, round, or step replaces the snapshot. Counters start at zero and reset with the process.

A selected wallet passed its eligibility or sortition check. A repeated check contributes only when the owner performs the check again. Signing, proposal selection, or durable admission can still fail. A zero-weight result denotes a known draw with no weight. Use the existing `rustaxa_validator_votes_total` for newly admitted durable votes. Handoffs distinguish a freshly signed vote, retained own vote, and scheduled own-vote delivery. The denominator is one actual local vote transport call. Scheduled reward bundles and pillar votes use other paths. A retry counts only if it makes another actual transport attempt. A locally accepted handoff does not establish peer receipt or acceptance.

Compare `rustaxa_pbft_quorum_max_verified_weight < bool rustaxa_pbft_quorum_threshold` for the protocol value of interest. The comparison returns 1 for support below threshold, 0 for support at or above threshold, and no series when the threshold is unavailable. Check the corresponding snapshot phase, then compare recent selections, admitted votes and handoffs. A zero-weight draw can explain eligible stake with no new vote. Failed handoffs can explain durable local votes with poor delivery.

## Peer startup

`rustaxa_network_connection_attempts_total{direction}` counts accepted inbound TCP sockets and outbound TCP dials that the host actually starts. `direction` is `inbound` or `outbound`. Reads before the first event show zero. These counters reset on process start.

`rustaxa_network_connection_outcomes_total{direction,outcome}` exposes the connection stages. Outbound dials can report `tcp_dial_failed`. Both directions can report `handshake_failed`, `authenticated`, `setup_failed`, or `cancelled`. Authentication covers the RLPx session and Hello handshake. A shutdown that interrupts a pending attempt can report cancellation. Peer pressure can refuse the authenticated session (`pressure_refused`). Successful status admission records `usable` once for that session. Pressure refusal and usable admission occur downstream of authentication, so each is a separate event. Attempts have two series. Outcomes have thirteen. Backlogged inbound sockets, skipped outbound dials, and outbound workers that fail to start contribute no attempts. An inbound handshake worker that fails to start records a setup failure after acceptance. If the session reader fails to start after authentication, the same direction records both `authenticated` and `setup_failed`. The session never reaches `usable`.

Use `increase(rustaxa_network_connection_attempts_total[5m])` with `network_peers_count` and `increase(rustaxa_network_connection_outcomes_total[5m])`. Zero attempts and zero usable peers point to discovery or peer configuration. Failed TCP dials and handshakes identify later stages. Authentication with zero usable admissions points to the status or admission stage.

## Public request lifecycle

| Family | Type and maximum series | Meaning |
| --- | --- | --- |
| `rustaxa_api_requests_in_flight` | Gauge, 3 | Started requests awaiting reply completion. HTTP starts at the parsed request headers before body collection and ends when the reply flushes. WebSocket starts with a complete RPC request message and ends after a successful reply send. |
| `rustaxa_api_requests_unfinished_total` | Counter, 3 | Started requests settled by disconnect, timeout, cancellation or teardown before reply completion. |
| `rustaxa_listener_accept_failures_total` | Counter, 4 | Actual failed socket accepts per listening transport. Repeated failed accept calls each contribute one. |
| `rustaxa_listener_accept_available` | Gauge, 4 | Active accept loop status. The loop starts at 1, falls to 0 on an accept error, and returns to 1 on a successful accept. No client activity preserves the last evidence. The series is absent before the listener starts and after it stops. |

Labels are `service,transport`. Request families use `rpc,http`, `rpc,websocket`, and `graphql,http`. Listener families also include `metrics,http`. Request metrics exclude the metrics endpoint, accepted sockets without requests, WebSocket handshakes, control frames and subscription notifications. Each JSON-RPC batch is one request. An unfinished request contributes no completed request or reply items. An uninterruptible handler can stay in flight until its reply fails or its task ends. Counters start at zero on process start. Request gauges start at zero.

Compare the in-flight gauge with `rate(rustaxa_api_requests_total[5m])` and `rate(rustaxa_api_requests_unfinished_total[5m])`. Rising in-flight requests with flat completion counts point to work waiting for completion. Unfinished requests show failures after a request began. Check listener accept metrics separately to identify socket accept failures.

From the RPC client's network, run a time-bounded read-only probe against its RPC endpoint while a separate process scrapes the metrics endpoint. Replace the example host and port with the configured RPC listener.

```sh
curl --connect-timeout 2 --max-time 5 --fail-with-body --silent --show-error \
  -H 'Content-Type: application/json' \
  --data '{"jsonrpc":"2.0","method":"eth_blockNumber","params":[],"id":1}' \
  http://validator.example:7777/
```

Check for a JSON-RPC `result` that contains the block number. A successful reply increments `rustaxa_api_requests_total{service="rpc",transport="http",outcome="success"}`. A client timeout alone does not establish whether the server started or finished the request. Use the separate scrape to check.

## Deployment monitoring

Use the [deployment monitoring configuration and runbook](deployment/monitoring.md)
to compare finalized Ethereum hashes with an independent reference, probe the
public RPC path from a client network, and match the data directory to its
host filesystem and block device. The Prometheus rules use a common
`validator,network` label pair to correlate these checks with validator
request and commit metrics.

## Performance signals

The performance families share the `rustaxa_` prefix. Counters describe
events in this process and reset on restart. An absent gauge has no valid
observation. A zero gauge represents a known empty state. Gauge values
from different owners can reflect different instants. Use changes over a
window or sample after drain to reconcile event totals.

The additional counters and timings are enabled when a metrics listener is configured.
For a paired overhead comparison, set `RUSTAXA_VALIDATOR_SIGNALS=0` before
startup to disable these additional metrics. Keep the Prometheus listener
and workload settings fixed across runs. The [performance capture](logging.md#validator-performance-capture)
has a separate enable flag.

| Decision | Families (omit `rustaxa_`) | Interpretation |
| --- | --- | --- |
| Did a voter reach certification? | `pbft_cert_decisions_total`, `pbft_cert_stage_last_completed_timestamp_seconds`, `pbft_cert_stage_in_flight_timestamp_seconds` | Compare stage age with quorum freshness. Use the accompanying period and round gauges to locate the observation. Use the capture to join stages for the same candidate. |
| Was prepared work discarded? | `pbft_proposal_preparation_*`, `pbft_preparation_*`, `pbft_ordered_work` | Proposal and certified-period preparation have separate denominators. Compare discarded work and the last applied workload with durable progress. |
| Is a proposal waiting for DAG work? | `dag_ingress_blocks_total`, `dag_repair_total`, `dag_repair_oldest_seconds`, `dag_proposal_skips_total`, `dag_proposal_members`, `dag_proposal_pack_stops_total`, `dag_proposal_gas` | A request sent and a dependency resolved are separate events. Check initial proposal skips before interpreting the existing VDF-start outcome totals. |
| Did a request reach admission and reply completion? | `rpc_http_connection_queue_seconds`, `rpc_http_connection_queue_by_class_seconds`, `rpc_http_dispatch_delay_seconds`, `rpc_http_active_method_seconds`, `rpc_http_reply_completion_seconds`, `rpc_http_reply_outcomes_total`, `rpc_http_pre_dispatch_end_total`, `rpc_http_submit_*`, `rpc_http_receipt_batch*` | Connection queue starts at userspace accept. Dispatch delay measures the instrumented parsed request path. Reply completion reports local flush. The batch size counts receipt items once per request. |
| Did the gate or publication phase delay a caller? | `application_gate_wait_seconds`, `application_gate_hold_seconds`, `application_gate_active`, `application_receipt_reads_total`, `application_publication_phase_seconds`, `application_publication_phase_active` | Check wait by caller and result, then hold and publication phase. With capture disabled, the metrics sample one in sixteen miscellaneous gate attempts per thread. Named callers have full coverage. Aggregate overlap can suggest a cause. The capture links specific intervals. |
| Are packets stalled in a lane or at an application owner? | `peer_packet_queue_events_total`, `peer_packet_queue_depth`, `peer_packet_queue_peak_depth`, `peer_packet_queue_residence_seconds`, `peer_packet_owner_seconds` | Split application wait from service with a sample of about one in sixteen packet IDs. High-water depth retains a burst missed by a scrape. Check completion and reserve rejection during a stall. |
| Is writer capacity delaying healthy traffic? | `peer_deferred_write_events_total`, `peer_deferred_write_seconds`, `peer_deferred_response_fallbacks_total`, `peer_deferred_relay_fallbacks_total`, `peer_deferred_write_usage`, `peer_deferred_write_oldest_milliseconds` | Job and charged byte usage describe local reservation. The scheduler refreshes oldest age while it runs. Confirm peer receipt with a separate receiver. |
| Did transaction packets add new work? | `peer_transaction_packets_total`, `peer_transaction_members_total` | Use member outcomes for new admissions, already known members, rejects and unfinished batches. A packet can carry multiple members. |

New histograms publish a label combination after its first observation.
Packet queue counters publish a combination after its first event. Missing
series before that point indicate no observation. Use the existing process
and collector metrics to distinguish a quiet node from missing telemetry.

The performance schema has a tested maximum of 1,800 series per process,
including histogram buckets, sums and counts. Duration histograms use the
standard eight finite duration bounds. Value histograms for member counts
use bounds of 1, 2, 4, 8, 16, 32, 128 and 1,024.

For an overview during a stall, show these series for the same validator.

| Panel | PromQL |
| --- | --- |
| Durable head | `rustaxa_finalized_period` |
| Quorum evidence age | `time() - rustaxa_collector_last_success_timestamp_seconds{collector="pbft_quorum"}` |
| Recent certification stages | `time() - rustaxa_pbft_cert_stage_last_completed_timestamp_seconds`. Show the period and round beside each stage. Several stages can complete in the same second. |
| Pending public RPC | `rustaxa_api_requests_in_flight{service="rpc"}` |
| Held application gate | `rustaxa_application_gate_active` beside `rustaxa_application_publication_phase_active` |

### Finalized user transaction outcomes

`rustaxa_finalized_user_transaction_outcomes_total{outcome}` counts top-level
user transactions after their period reaches durable publication. The
labels distinguish success, revert, out-of-gas and other typed engine
failures. System transactions are excluded. `unknown` includes failed
receipts whose typed reason is unavailable during recovery. An ordinary
reopen does not count the old chain again.

Check `rustaxa_finalized_user_transaction_outcomes_period` for the latest
scored period. This gauge can advance for an empty period. Sum the outcome
counts over the observation window and compare with canonical user
transaction counts at the same durable boundaries.

### Retained relay timing

`rustaxa_peer_deferred_relay_seconds{class,phase}` samples retained votes,
transaction gossip and DAG gossip. `wait_for_writer` ends when the socket
write starts. `writing` measures the local socket write. The
`rustaxa_peer_deferred_effect_cancellations_total{class}` counter covers
deferred effects cancelled before submission to a writer. Check completed
and cancelled writes separately when testing a disconnect. Use a receiving
peer to verify delivery.
