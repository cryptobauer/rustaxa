//! Measures native writes at the deferred sync session limit.

use rustaxa_execution::production_owner::socket_host::{
    benchmark::pin_current_thread, slow_peer_benchmark::DeferredUsage,
};

use super::{behavior::wait_for_samples, fixtures::transaction_packet, peer::sleep_until, *};

#[path = "saturation/report.rs"]
mod report;

use report::{Arm, Destination, Group, Row, SyncRead};

const DEFERRED_SLOTS: usize = 4;
const MAX_DEFERRED_BYTES: usize = 128 * 1024 * 1024;
const REQUEST_LEAD: Duration = Duration::from_millis(25);
const VOTE_INTERVAL: Duration = Duration::from_micros(500);
const GOSSIP_INTERVAL: Duration = Duration::from_millis(5);
const SINKS: usize = 2;

#[test]
fn packet_pipeline_writer_saturation_smoke() -> Result<()> {
    compare(5, 1, 4)
}

#[test]
#[ignore = "Release measurement with 1,024 distinct healthy vote receipts per reader condition."]
fn packet_pipeline_writer_saturation_release() -> Result<()> {
    let count = env::var("RUSTAXA_S8_SLOW_SESSIONS")
        .context("Set RUSTAXA_S8_SLOW_SESSIONS to 1, 2, 4, or 5")?
        .parse()?;
    ensure!([1, 2, 4, 5].contains(&count), "Invalid sync session count");
    compare(count, 32, 32)
}

struct Workload {
    period: Vec<u8>,
    sync: Vec<u8>,
    sync_hash: H256,
    groups: Vec<Batch>,
    preload: Vec<u8>,
    hash: H256,
}

struct Batch {
    votes: Vec<VoteFixture>,
    transaction: Vec<u8>,
    transaction_hash: H256,
}

impl Workload {
    fn new(fixture: &Fixture, groups: usize, group_size: usize) -> Result<Self> {
        let period = sync_period(fixture)?;
        let mut sync = RlpStream::new_list(3);
        sync.append(&true).append_raw(&period, 1).append(&0u8);
        let sync = sync.out().to_vec();

        let mut round = 0;
        let mut seen_votes = HashSet::new();
        let sync_hash = keccak256(&sync);
        let mut transcript = sync_hash.0.to_vec();
        let mut hashes = Vec::new();
        let mut batches = Vec::with_capacity(groups);
        for nonce in 0..groups {
            let transaction = fixture.transaction(nonce as u64)?;
            let transaction_hash = keccak256(&transaction);
            hashes.push(transaction_hash);
            let transaction = transaction_packet(&[transaction], &[]);
            transcript.extend_from_slice(keccak256(&transaction).as_bytes());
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
                transaction,
                transaction_hash,
            });
        }
        ensure!(
            hashes.iter().collect::<HashSet<_>>().len() == groups,
            "Duplicate transaction fixture"
        );
        Ok(Self {
            period,
            sync,
            sync_hash,
            groups: batches,
            preload: transaction_packet(&[], &hashes),
            hash: keccak256(&transcript),
        })
    }
}

fn compare(sync_count: usize, groups: usize, group_size: usize) -> Result<()> {
    let root = tempfile::tempdir()?;
    let fixture = Fixture::with_votes(&root.path().join("inputs"), 0, 0, 1)?;
    let work = Workload::new(&fixture, groups, group_size)?;
    let slow_first = env::var("RUSTAXA_SLOW_PEER_FIRST").is_ok_and(|first| first == "slow");
    let mut p99 = [[0; 2]; 2];
    for slow in [slow_first, !slow_first] {
        let reader = if slow { "slow" } else { "healthy" };
        let app = fixture.open(&root.path().join(reader))?;
        app.stage_benchmark_sync_data(&work.period)?;
        let report = run_arm(&app, &work, sync_count, slow)
            .with_context(|| format!("{sync_count} {reader} sync readers"))?;
        p99[usize::from(slow)] = report.print(reader, sync_count, work.hash);
        if let Some(directory) = env::var_os("RUSTAXA_S8_WRITER_RESULTS_DIR") {
            report.write_csv(
                &Path::new(&directory).join(format!("{reader}.csv")),
                work.hash,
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
    let (host, collector, status) =
        start_host_with_settings(app, vote_count as u64, sync_count + 3, GOSSIP_INTERVAL)?;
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

    let trace = host.trace_benchmark_saturation_writes()?;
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
        (6, "TransactionPacket", work.groups.len()),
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
        (6, "TransactionPacket", SINKS * work.groups.len()),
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

struct SyncOffer {
    time: Instant,
    ready: Option<(Instant, usize)>,
}

#[allow(
    clippy::too_many_arguments,
    reason = "The same endpoints and fixture inputs serve both reader conditions."
)]
fn run_batch(
    host: &ProductionNetworkHost,
    trace: &WriteTrace,
    sync: &mut [Endpoint],
    source: &mut Endpoint,
    sinks: &mut [Endpoint; SINKS],
    batch: &Batch,
    work: &Workload,
    slow: bool,
    producer_cpu: Option<usize>,
) -> Result<Group> {
    let expected_sync = work.sync.as_slice();
    let barrier_count = DEFERRED_SLOTS.min(sync.len());
    let mut sync_offers = Vec::with_capacity(sync.len());
    for peer in &mut sync[..barrier_count] {
        let time = Instant::now();
        peer.request_sync()?;
        sync_offers.push(SyncOffer {
            time,
            ready: Some(peer.wait_for_sync_bytes()?),
        });
    }
    let (queued_jobs, queued_bytes) = host.benchmark_pending_socket_writes()?;
    ensure!(
        queued_jobs == barrier_count
            && (expected_sync.len() * barrier_count..=MAX_DEFERRED_BYTES).contains(&queued_bytes),
        "Wrong deferred capacity at the ready barrier: {queued_jobs} jobs and {queued_bytes} bytes"
    );
    for peer in &mut sync[barrier_count..] {
        let time = Instant::now();
        peer.request_sync()?;
        sync_offers.push(SyncOffer { time, ready: None });
    }
    // An over-limit request must leave the offered workload on the same schedule.
    let read_gate = Instant::now();
    let paced_start = read_gate + REQUEST_LEAD;
    let release = if slow {
        paced_start + READ_PAUSE
    } else {
        read_gate
    };

    let (sync_reads, sink_reads, offers) = thread::scope(|scope| -> Result<_> {
        let readers = sync
            .iter_mut()
            .zip(sync_offers)
            .map(|(peer, offer)| {
                scope.spawn(move || {
                    let (pending, readable_bytes) = match offer.ready {
                        Some(ready) => ready,
                        None => peer.wait_for_sync_bytes()?,
                    };
                    sleep_until(release);
                    let read_start = Instant::now();
                    let (receipt, payload) = peer.receive(PacketType::PbftSyncPacket)?;
                    ensure!(
                        payload.as_ref() == expected_sync,
                        "Sync bytes differ at {:?}",
                        peer.id
                    );
                    Ok::<_, anyhow::Error>((
                        peer.id,
                        SyncRead {
                            offer: offer.time,
                            pending,
                            readable_bytes,
                            read_start,
                            receipt,
                        },
                    ))
                })
            })
            .collect::<Vec<_>>();
        let sinks = sinks
            .iter_mut()
            .map(|sink| {
                scope.spawn(move || Ok::<_, anyhow::Error>((sink.id, read_healthy(sink, batch)?)))
            })
            .collect::<Vec<_>>();
        let producer = scope.spawn(move || -> Result<_> {
            if let Some(cpu) = producer_cpu {
                pin_current_thread(cpu)?;
            }
            sleep_until(paced_start);
            let transaction_offer = Instant::now();
            source.send_transactions(&batch.transaction)?;
            let mut vote_offers = Vec::with_capacity(batch.votes.len());
            for (index, vote) in batch.votes.iter().enumerate() {
                sleep_until(paced_start + VOTE_INTERVAL * u32::try_from(index)?);
                vote_offers.push(Instant::now());
                source.send_vote(vote)?;
            }
            Ok((transaction_offer, vote_offers))
        });
        let offers = producer.join().expect("Producer thread")?;
        let sync_reads = readers
            .into_iter()
            .map(|thread| thread.join().expect("Sync reader thread"))
            .collect::<Result<Vec<_>>>()?;
        let sink_reads = sinks
            .into_iter()
            .map(|thread| thread.join().expect("Healthy reader thread"))
            .collect::<Result<Vec<_>>>()?;
        Ok((sync_reads, sink_reads, offers))
    })?;
    let samples = wait_for_samples(trace, sync.len() + SINKS * (batch.votes.len() + 1))?;
    let mut writes: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for sample in samples {
        writes
            .entry(sample.write.start.target)
            .or_default()
            .push(sample);
    }
    let mut rows = Vec::new();
    for (index, (target, read)) in sync_reads.into_iter().enumerate() {
        let mut queue = writes
            .remove(&target)
            .context("Missing sync acknowledgment")?;
        ensure!(queue.len() == 1, "Unexpected write to sync peer");
        let sample = queue.pop().context("Missing sync write")?;
        let write = &sample.write;
        ensure!(
            write.start.packet == PacketType::PbftSyncPacket
                && write.start.bytes == expected_sync.len()
                && write.start.started <= read.pending
                && read.pending <= read.read_start
                && read.read_start <= read.receipt,
            "Sync write size or order differs"
        );
        if slow {
            ensure!(
                release <= read.read_start && read.read_start <= write.completed,
                "Sync write completed before release of the stalled reader"
            );
            ensure!(
                offers.0 < release && offers.1.iter().all(|offer| *offer < release),
                "Producer missed the stalled reader window"
            );
        }
        let timing = Timings {
            offer: read.offer,
            receipt: read.receipt,
            sample,
        };
        timing.verify()?;
        rows.push(Row {
            destination: Destination::Sync(index),
            kind: PacketType::PbftSyncPacket,
            index: 0,
            hash: work.sync_hash,
            timing,
            sync: Some(read),
        });
    }
    for (index, (target, reads)) in sink_reads.into_iter().enumerate() {
        let samples = writes
            .remove(&target)
            .context("Missing healthy acknowledgments")?;
        check_healthy_writes(index, batch, reads, &offers, samples, &mut rows)?;
    }
    ensure!(writes.is_empty(), "Unexpected write destinations");
    Ok(Group {
        rows,
        queued_jobs,
        queued_bytes,
        paced_start,
    })
}

struct HealthyRead {
    votes: Vec<Instant>,
    gossip: Instant,
}

fn read_healthy(sink: &mut Endpoint, group: &Batch) -> Result<HealthyRead> {
    let mut votes = Vec::with_capacity(group.votes.len());
    let mut gossip = None;
    for _ in 0..=group.votes.len() {
        let (receipt, kind, bytes) =
            sink.receive_one_of(&[PacketType::VotePacket, PacketType::TransactionPacket])?;
        if kind == PacketType::VotePacket {
            let expected = group
                .votes
                .get(votes.len())
                .context("Unexpected vote receipt")?;
            ensure!(
                bytes.as_ref() == expected.packet,
                "Vote bytes or order differ"
            );
            votes.push(receipt);
        } else {
            ensure!(
                gossip.is_none() && bytes.as_ref() == group.transaction,
                "Transaction gossip bytes or count differ"
            );
            gossip = Some(receipt);
        }
    }
    ensure!(votes.len() == group.votes.len(), "Missing physical votes");
    Ok(HealthyRead {
        votes,
        gossip: gossip.context("Missing physical transaction gossip")?,
    })
}

fn check_healthy_writes(
    sink: usize,
    batch: &Batch,
    reads: HealthyRead,
    offers: &(Instant, Vec<Instant>),
    samples: Vec<WriteSample>,
    rows: &mut Vec<Row>,
) -> Result<()> {
    let mut votes = 0;
    let mut gossip = false;
    for sample in samples {
        let write = &sample.write.start;
        let kind = write.packet;
        let (index, hash, bytes, offer, receipt) = match kind {
            PacketType::VotePacket => {
                let expected = batch
                    .votes
                    .get(votes)
                    .context("Unexpected vote acknowledgment")?;
                ensure!(
                    write.object_hash == expected.hash.0,
                    "Vote acknowledgment order differs"
                );
                let row = (
                    votes,
                    expected.hash,
                    expected.packet.len(),
                    offers.1[votes],
                    reads.votes[votes],
                );
                votes += 1;
                row
            }
            PacketType::TransactionPacket => {
                ensure!(!gossip, "Duplicate gossip acknowledgment");
                gossip = true;
                (
                    0,
                    batch.transaction_hash,
                    batch.transaction.len(),
                    offers.0,
                    reads.gossip,
                )
            }
            _ => anyhow::bail!("Unexpected healthy write"),
        };
        ensure!(write.bytes == bytes, "Unexpected healthy write size");
        let timing = Timings {
            offer,
            receipt,
            sample,
        };
        timing.verify()?;
        rows.push(Row {
            destination: Destination::Healthy(sink),
            kind,
            index,
            hash,
            timing,
            sync: None,
        });
    }
    ensure!(
        votes == batch.votes.len() && gossip,
        "Healthy acknowledgments missing"
    );
    Ok(())
}
