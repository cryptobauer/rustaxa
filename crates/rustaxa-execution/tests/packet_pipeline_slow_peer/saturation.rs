//! Measures native writes at the deferred sync session limit.

use rustaxa_network::{host::MAX_DEFERRED_SYNC_WRITES, transport::PACKET_LIMIT};
use rustaxa_types::validator_signals::network::{
    DEFERRED_RESPONSE_FALLBACKS, DEFERRED_USAGE, DEFERRED_WRITES, PACKET_QUEUE, PacketClass,
    QueueOutcome, ResponseFallback, WriterOutcome, queue_row,
};

use rustaxa_execution::production_owner::socket_host::{
    benchmark::pin_current_thread, slow_peer_benchmark::DeferredUsage,
};

use super::{
    behavior::wait_for_samples,
    fixtures::{SenderPhase, transaction_packet},
    peer::sleep_until,
    *,
};

#[path = "saturation/batch.rs"]
mod batch;

#[path = "saturation/report.rs"]
mod report;

use batch::{Offer, run_batch};
use report::{Arm, Destination, Group, Row, SyncRead};

const DEFERRED_SLOTS: usize = 4;
const MAX_DEFERRED_BYTES: usize = 128 * 1024 * 1024;
const REQUEST_LEAD: Duration = Duration::from_millis(25);
const VOTE_INTERVAL: Duration = Duration::from_micros(500);
const GOSSIP_INTERVAL: Duration = Duration::from_millis(5);
const SINKS: usize = 2;
const SWEEP_BATCHES: usize = 20;
const SWEEP_OFFERS: usize = 10;
const POST_RELEASE_LEAD: Duration = Duration::from_millis(250);
const POST_RELEASE_INTERVAL: Duration = Duration::from_millis(18);

#[test]
fn packet_pipeline_writer_saturation_smoke() -> Result<()> {
    compare(5, 1, 4, None)
}

#[test]
#[ignore = "Release measurement with 1,024 distinct healthy vote receipts per reader condition."]
fn packet_pipeline_writer_saturation_release() -> Result<()> {
    let count = env::var("RUSTAXA_S8_SLOW_SESSIONS")
        .context("Set RUSTAXA_S8_SLOW_SESSIONS to 1, 2, 4, or 5")?
        .parse()?;
    ensure!([1, 2, 4, 5].contains(&count), "Invalid sync session count");
    compare(count, 32, 32, None)
}

#[test]
fn packet_pipeline_writer_sweep_smoke() -> Result<()> {
    for (sessions, sync_mib) in [(5, 23), (6, 33), (8, 8)] {
        compare(
            sessions,
            1,
            SWEEP_OFFERS,
            Some(Sweep { sync_mib, trial: 1 }),
        )?;
    }
    Ok(())
}

#[test]
#[ignore = "Paired release measurement for one Section 9 session count, response size and trial."]
fn packet_pipeline_writer_sweep_release() -> Result<()> {
    let count = sweep_value("RUSTAXA_S9_WRITER_SESSIONS")?;
    let sync_mib = sweep_value("RUSTAXA_S9_WRITER_SYNC_MIB")?;
    let trial = sweep_value("RUSTAXA_S9_WRITER_TRIAL")?;
    ensure!(
        [1, 4, 5, 6, 8].contains(&count),
        "Invalid sync session count"
    );
    ensure!([8, 23, 33].contains(&sync_mib), "Invalid response size");
    ensure!((1..=5).contains(&trial), "Invalid trial number");
    compare(
        count,
        SWEEP_BATCHES,
        SWEEP_OFFERS,
        Some(Sweep { sync_mib, trial }),
    )
}

fn sweep_value(name: &str) -> Result<usize> {
    env::var(name)
        .with_context(|| format!("Set {name}"))?
        .parse()
        .with_context(|| format!("Expected an integer in {name}"))
}

#[derive(Clone, Copy)]
struct Sweep {
    sync_mib: usize,
    trial: usize,
}

struct Workload {
    period: Vec<u8>,
    sync: Vec<u8>,
    sync_hash: H256,
    groups: Vec<Batch>,
    preload: Vec<u8>,
    hash: H256,
    round: u64,
    sweep: Option<Sweep>,
}

struct Batch {
    votes: Vec<VoteFixture>,
    transactions: Vec<Transaction>,
}

struct Transaction {
    packet: Vec<u8>,
    hash: H256,
}

impl Workload {
    fn new(
        fixture: &Fixture,
        groups: usize,
        group_size: usize,
        sweep: Option<Sweep>,
    ) -> Result<Self> {
        let period = if let Some(sweep) = sweep {
            // The varied prefix fills the TCP buffers. The remaining data keeps transfer time bounded.
            sync_period_with_transactions(fixture, (sweep.sync_mib * 16) as u64, 96)?
        } else {
            sync_period(fixture)?
        };
        let mut sync = RlpStream::new_list(3);
        sync.append(&true).append_raw(&period, 1).append(&0u8);
        let sync = sync.out().to_vec();

        ensure!(
            sync.len() < PACKET_LIMIT,
            "Sync response exceeds the packet limit"
        );
        let mut round = sweep.map_or(0, |sweep| {
            ((sweep.trial - 1) * SWEEP_BATCHES * SWEEP_OFFERS) as u64
        });
        let transactions_per_group = if sweep.is_some() { group_size } else { 1 };
        let mut seen_votes = HashSet::new();
        let sync_hash = keccak256(&sync);
        let mut transcript = sync_hash.0.to_vec();
        let mut hashes = Vec::new();
        let mut batches = Vec::with_capacity(groups);
        for group in 0..groups {
            let mut transactions = Vec::with_capacity(transactions_per_group);
            for index in 0..transactions_per_group {
                let nonce = (group * transactions_per_group + index) as u64;
                let transaction = if let Some(sweep) = sweep {
                    fixture.transaction_with_value(
                        SenderPhase::Measured,
                        0,
                        nonce,
                        sweep.trial as u64,
                    )?
                } else {
                    fixture.transaction(nonce)?
                };
                let hash = keccak256(&transaction);
                hashes.push(hash);
                let packet = transaction_packet(&[transaction], &[]);
                transcript.extend_from_slice(keccak256(&packet).as_bytes());
                transactions.push(Transaction { packet, hash });
            }
            let mut votes = Vec::with_capacity(group_size);
            for _ in 0..group_size {
                round += 1;
                let vote = Fixture::validator_vote(0, round)?;
                ensure!(seen_votes.insert(vote.hash), "Duplicate vote fixture");
                transcript.extend_from_slice(keccak256(&vote.packet).as_bytes());
                votes.push(vote);
            }
            batches.push(Batch {
                votes,
                transactions,
            });
        }
        ensure!(
            hashes.iter().collect::<HashSet<_>>().len() == groups * transactions_per_group,
            "Duplicate transaction fixture"
        );
        Ok(Self {
            period,
            sync,
            sync_hash,
            groups: batches,
            preload: transaction_packet(&[], &hashes),
            hash: keccak256(&transcript),
            round,
            sweep,
        })
    }
}

fn compare(
    sync_count: usize,
    groups: usize,
    group_size: usize,
    sweep: Option<Sweep>,
) -> Result<()> {
    let root = tempfile::tempdir()?;
    let fixture = Fixture::with_votes(
        &root.path().join("inputs"),
        usize::from(sweep.is_some()),
        0,
        1,
    )?;
    let work = Workload::new(&fixture, groups, group_size, sweep)?;
    if let Some(sweep) = sweep {
        println!(
            "sessions={sync_count} sync_mib={} sync_payload_bytes={} offered_sync_payload_bytes={} trial={} fixture_hash={:#x}",
            sweep.sync_mib,
            work.sync.len(),
            sync_count * work.sync.len(),
            sweep.trial,
            work.hash,
        );
    }
    let slow_first = env::var("RUSTAXA_SLOW_PEER_FIRST").is_ok_and(|first| first == "slow");
    let mut p99 = [[0; 2]; 2];
    for slow in [slow_first, !slow_first] {
        let reader = if slow { "slow" } else { "healthy" };
        let app = fixture.open(&root.path().join(reader))?;
        app.stage_benchmark_sync_data(&work.period)?;
        let report = run_arm(&app, &work, sync_count, slow)
            .with_context(|| format!("{sync_count} {reader} sync readers"))?;
        p99[usize::from(slow)] = report.print(reader, sync_count, work.hash);
        if sweep.is_some() {
            report.print_sweep(reader, sync_count);
        }
        let output = if sweep.is_some() {
            "RUSTAXA_S9_WRITER_RESULTS_DIR"
        } else {
            "RUSTAXA_S8_WRITER_RESULTS_DIR"
        };
        if let Some(directory) = env::var_os(output) {
            report.write_csv(
                &Path::new(&directory).join(format!("{reader}.csv")),
                work.hash,
                sweep.is_some(),
            )?;
        }
    }
    let [vote, gossip] = [0, 1].map(|index| p99[1][index] as i128 - p99[0][index] as i128);
    println!("sessions={sync_count} excess_vote_p99_ns={vote} excess_gossip_p99_ns={gossip}");
    Ok(())
}

fn affinity(name: &str) -> Result<Option<usize>> {
    env::var_os(name)
        .map(|value| {
            value
                .to_str()
                .context("Affinity value is not UTF-8")?
                .parse()
                .with_context(|| format!("Expected one CPU in {name}"))
        })
        .transpose()
}

fn run_arm(
    app: &rustaxa_execution::ProductionApplication,
    work: &Workload,
    sync_count: usize,
    slow: bool,
) -> Result<Arm> {
    let vote_count: usize = work.groups.iter().map(|group| group.votes.len()).sum();
    let transaction_count: usize = work
        .groups
        .iter()
        .map(|group| group.transactions.len())
        .sum();
    let (host, collector, status) =
        start_host_with_settings(app, work.round, sync_count + 3, GOSSIP_INTERVAL)?;
    let scheduler_cpu = affinity("RUSTAXA_PIPELINE_SCHEDULER_CPU")?;
    let producer_cpu = affinity("RUSTAXA_PIPELINE_PRODUCER_CPUS")?;
    if let Some(cpu) = scheduler_cpu {
        host.pin_benchmark_scheduler(cpu)?;
    }
    let mut sync = (0..sync_count)
        .map(|index| Endpoint::connect(&host, 5 + index as u8, TarcapVersion::V5, &status))
        .collect::<Result<Vec<_>>>()?;
    let mut source = Endpoint::connect(&host, 2, TarcapVersion::V6, &status)?;
    let mut sinks = [
        Endpoint::connect(&host, 3, TarcapVersion::V6, &status)?,
        Endpoint::connect(&host, 4, TarcapVersion::V6, &status)?,
    ];
    wait_for_peers(&host, sync_count + 3)?;

    // Each sync peer advertises the hashes it already knows to the gossip planner.
    for peer in &mut sync {
        peer.send_transactions(&work.preload)?;
    }
    let deadline = Instant::now() + WAIT;
    while inbound_accepted(&collector, 5, "TransactionPacket") != sync_count as u64 {
        ensure!(
            Instant::now() < deadline,
            "Sync peer transaction hashes did not reach the owner"
        );
        thread::sleep(Duration::from_micros(100));
    }

    let mut sessions = BTreeMap::new();
    if work.sweep.is_some() {
        for peer in sync.iter().chain(&sinks) {
            let session = host
                .benchmark_session_id(peer.id)?
                .context("Missing ready session")?;
            ensure!(
                sessions.insert(peer.id, session).is_none(),
                "Duplicate peer identity"
            );
        }
    }
    let trace = host.trace_benchmark_saturation_writes()?;
    let signals =
        (work.sweep.is_some() && work.groups.len() == SWEEP_BATCHES).then(WriterSignals::read);
    let cpu = process_cpu()?;
    let clock = Instant::now();
    let mut groups = Vec::with_capacity(work.groups.len());
    let mut effect_ids = HashSet::new();
    for (index, batch) in work.groups.iter().enumerate() {
        let group = run_batch(
            &host,
            &trace,
            &mut sync,
            &mut source,
            &mut sinks,
            batch,
            work,
            slow,
            producer_cpu,
        )
        .with_context(|| format!("Batch {index}"))?;
        for row in &group.rows {
            ensure!(
                effect_ids.insert(row.timing.sample.write.start.effect_id),
                "Duplicate native effect acknowledgment"
            );
        }
        groups.push(group);
    }
    let elapsed = clock.elapsed();
    let cpu = process_cpu()? - cpu;

    for (version, kind, expected) in [
        (5, "GetPbftSyncPacket", sync_count * work.groups.len()),
        (6, "VotePacket", vote_count),
        (6, "TransactionPacket", transaction_count),
    ] {
        ensure!(
            inbound_accepted(&collector, version, kind) == expected as u64,
            "Unexpected {kind} admissions"
        );
    }
    let snapshot = collector.snapshot();
    for (version, kind, expected) in [
        (5, "PbftSyncPacket", sync_count * work.groups.len()),
        (6, "VotePacket", SINKS * vote_count),
        (6, "TransactionPacket", SINKS * transaction_count),
    ] {
        let row = snapshot
            .rows
            .iter()
            .find(|row| row.version == version && row.kind == kind);
        ensure!(
            row.is_some_and(|row| row.outbound == expected as u64),
            "Unexpected {kind} outbound count"
        );
    }
    ensure!(
        host.benchmark_packet_reservations()? == (0, 0),
        "Ingress reservations remain"
    );
    ensure!(
        host.benchmark_pending_socket_writes()? == (0, 0),
        "Pending socket writes remain"
    );
    host.stop_and_join();
    ensure!(trace.take().is_empty(), "Unexpected writes at shutdown");
    if let Some(before) = signals {
        before.verify(&groups, vote_count, transaction_count, slow)?;
    }
    ensure!(
        trace.shutdown_usage() == Some(DeferredUsage::default()),
        "Deferred reservations remain"
    );
    ensure!(
        app.benchmark_effect_counts()? == (0, 0),
        "Native effects remain"
    );
    for (index, sink) in sinks.iter().enumerate() {
        let ids = groups
            .iter()
            .flat_map(|group| group.rows.iter())
            .filter(|row| {
                row.destination == Destination::Healthy(index) && row.kind == PacketType::VotePacket
            })
            .map(|row| {
                let start = &row.timing.sample.write.start;
                (start.target, start.source_id)
            })
            .collect::<Vec<_>>();
        ensure!(
            ids.len() == vote_count
                && ids.iter().all(|(target, _)| *target == sink.id)
                && ids.windows(2).all(|ids| ids[0].1 < ids[1].1),
            "Vote sources are out of order for healthy peer {index}"
        );
    }
    Ok(Arm {
        groups,
        clock,
        elapsed,
        cpu,
        sessions,
    })
}

fn inbound_accepted(collector: &PacketCollector, version: u32, kind: &str) -> u64 {
    collector
        .snapshot()
        .rows
        .iter()
        .find(|row| row.version == version && row.kind == kind)
        .map_or(0, |row| *row.outcomes.get("domain_accepted").unwrap_or(&0))
}

struct WriterSignals {
    queued: [[u64; 3]; 2],
    deferred: u64,
    written: u64,
    byte_fallbacks: u64,
    job_fallbacks: u64,
}

impl WriterSignals {
    fn read() -> Self {
        Self {
            queued: [PacketClass::Vote, PacketClass::Transaction].map(|class| {
                [
                    QueueOutcome::Enqueued,
                    QueueOutcome::Dispatched,
                    QueueOutcome::Accepted,
                ]
                .map(|outcome| PACKET_QUEUE.get(queue_row(class, outcome)))
            }),
            deferred: DEFERRED_WRITES.get(WriterOutcome::Enqueued as usize),
            written: DEFERRED_WRITES.get(WriterOutcome::Written as usize),
            byte_fallbacks: DEFERRED_RESPONSE_FALLBACKS.get(ResponseFallback::ByteLimit as usize),
            job_fallbacks: DEFERRED_RESPONSE_FALLBACKS.get(ResponseFallback::JobLimit as usize),
        }
    }

    fn verify(self, groups: &[Group], votes: usize, transactions: usize, slow: bool) -> Result<()> {
        let end = Self::read();
        let (deferred, fallback) = groups
            .iter()
            .flat_map(|group| &group.rows)
            .filter(|row| row.sync.is_some())
            .fold((0, 0), |(deferred, fallback), row| {
                if row.timing.sample.write.deferred {
                    (deferred + 1, fallback)
                } else {
                    (deferred, fallback + 1)
                }
            });
        let byte_fallbacks = end.byte_fallbacks - self.byte_fallbacks;
        let job_fallbacks = end.job_fallbacks - self.job_fallbacks;
        let reader = if slow { "slow" } else { "healthy" };
        println!(
            "signals reader={reader} deferred_writes={deferred} byte_fallbacks={byte_fallbacks} job_fallbacks={job_fallbacks} votes={votes} transactions={transactions}"
        );
        ensure!(
            end.deferred - self.deferred == deferred
                && end.written - self.written == deferred
                && byte_fallbacks + job_fallbacks == fallback
                && DEFERRED_USAGE.get(0) == Some(0)
                && DEFERRED_USAGE.get(1) == Some(0),
            "Deferred write signals do not reconcile with physical writes"
        );
        for ((before, after), expected) in self
            .queued
            .into_iter()
            .zip(end.queued)
            .zip([votes, transactions])
        {
            ensure!(
                after
                    .into_iter()
                    .zip(before)
                    .all(|(end, start)| end - start == expected as u64),
                "Queue enqueue, dispatch and terminal signals do not reconcile"
            );
        }
        Ok(())
    }
}
