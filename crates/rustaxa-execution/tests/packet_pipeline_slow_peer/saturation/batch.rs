//! Offers and checks one matched batch on authenticated sockets.

use super::*;

const SWEEP_READY_SLOTS: usize = 5;

struct SyncOffer {
    time: Instant,
    ready: Option<(Instant, usize)>,
}

fn request_at_barrier(peer: &mut Endpoint) -> Result<SyncOffer> {
    let time = Instant::now();
    peer.request_sync()?;
    Ok(SyncOffer {
        time,
        ready: Some(peer.wait_for_sync_bytes()?),
    })
}

#[allow(
    clippy::too_many_arguments,
    reason = "The same endpoints and fixture inputs serve both reader conditions."
)]
pub(super) fn run_batch(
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
    let post_release_lead = work.sweep.map(|sweep| match sweep.sync_mib {
        23 => Duration::from_millis(750),
        33 => Duration::from_millis(1000),
        _ => POST_RELEASE_LEAD,
    });
    let mut sync_offers = Vec::with_capacity(sync.len());
    let capacity = if work.sweep.is_some() {
        sync_offers.push(request_at_barrier(&mut sync[0])?);
        let (jobs, charge) = host.benchmark_pending_socket_writes()?;
        ensure!(
            jobs == 1 && (expected_sync.len()..=MAX_DEFERRED_BYTES).contains(&charge),
            "Wrong deferred allocation for the first response: {jobs} jobs and {charge} bytes"
        );
        MAX_DEFERRED_SYNC_WRITES.min(MAX_DEFERRED_BYTES / charge)
    } else {
        DEFERRED_SLOTS
    }
    .min(sync.len());
    // Keep the offer schedule independent of the writer's job limit.
    let barrier_count = capacity.min(SWEEP_READY_SLOTS);
    for peer in &mut sync[sync_offers.len()..barrier_count] {
        sync_offers.push(request_at_barrier(peer)?);
    }
    let (queued_jobs, queued_bytes) = host.benchmark_pending_socket_writes()?;
    ensure!(
        queued_jobs == barrier_count
            && (expected_sync.len() * barrier_count..=MAX_DEFERRED_BYTES).contains(&queued_bytes),
        "Wrong deferred capacity at the ready barrier: {queued_jobs} jobs and {queued_bytes} bytes"
    );
    if let Some(sweep) = work.sweep {
        ensure!(
            queued_bytes.is_multiple_of(queued_jobs),
            "Equal responses have unequal charges"
        );
        let charge = queued_bytes / queued_jobs;
        ensure!(
            (charge * sync.len() > MAX_DEFERRED_BYTES)
                == match sweep.sync_mib {
                    8 => false,
                    23 => sync.len() >= 6,
                    _ => sync.len() >= 4,
                }
                && queued_jobs
                    == sync
                        .len()
                        .min(MAX_DEFERRED_SYNC_WRITES)
                        .min(MAX_DEFERRED_BYTES / charge)
                        .min(SWEEP_READY_SLOTS),
            "The response charges do not exercise the intended byte boundary"
        );
    }
    for peer in &mut sync[barrier_count..] {
        let time = Instant::now();
        peer.request_sync()?;
        sync_offers.push(SyncOffer { time, ready: None });
    }
    // An over-limit request must leave the offered workload on the same schedule.
    let read_gate = Instant::now();
    let paced_start = read_gate + REQUEST_LEAD;
    let planned_release = paced_start + READ_PAUSE;
    let release = if slow { planned_release } else { read_gate };

    // The smoke test checks one packet per offer even on a slow debug build.
    // The release measurement keeps every offer on its independent clock.
    let (gossip_seen, wait_for_gossip) = if work.sweep.is_some() && work.groups.len() == 1 {
        let (send, receive) = mpsc::channel();
        (Some(send), Some(receive))
    } else {
        (None, None)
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
                let seen = gossip_seen.clone();
                scope.spawn(move || {
                    Ok::<_, anyhow::Error>((sink.id, read_healthy(sink, batch, seen.as_ref())?))
                })
            })
            .collect::<Vec<_>>();
        let producer = scope.spawn(move || -> Result<_> {
            if let Some(cpu) = producer_cpu {
                pin_current_thread(cpu)?;
            }
            offer_batch(
                source,
                batch,
                post_release_lead,
                paced_start,
                planned_release,
                wait_for_gossip.as_ref(),
            )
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
    let samples = wait_for_samples(
        trace,
        sync.len() + SINKS * (batch.votes.len() + batch.transactions.len()),
    )?;
    let mut writes: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for sample in samples {
        writes
            .entry(sample.write.start.target)
            .or_default()
            .push(sample);
    }
    let mut rows = Vec::new();
    let mut blocked = Vec::new();
    let mut fallback = 0;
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
        }
        if work.sweep.is_some() && index < barrier_count {
            ensure!(write.deferred, "A ready-barrier write was not deferred");
        }
        fallback += usize::from(!write.deferred);
        blocked.push((read.pending, read.read_start.min(write.completed)));
        let offer = Offer {
            plan: read.offer,
            actual: read.offer,
        };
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
            packet_hash: work.sync_hash,
            offer,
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
    if work.sweep.is_some() {
        if capacity == sync.len() {
            ensure!(
                fallback == 0,
                "Sync writes fell back with sufficient capacity"
            );
        } else if slow {
            ensure!(fallback > 0, "No sync write fell back at saturation");
        }
    }
    if slow {
        for offer in offers.transactions.iter().chain(&offers.votes) {
            if offer.plan < planned_release {
                ensure!(
                    offer.actual < release,
                    "Producer missed the stalled reader window"
                );
                ensure!(
                    blocked
                        .iter()
                        .any(|(start, end)| (*start..*end).contains(&offer.actual)),
                    "No sync write was blocked at the measured overlap offer"
                );
            }
        }
    }
    Ok(Group {
        rows,
        queued_jobs,
        queued_bytes,
        paced_start,
        planned_release,
        post_release_lead,
        blocked,
    })
}

#[derive(Clone, Copy)]
pub(super) struct Offer {
    pub(super) plan: Instant,
    pub(super) actual: Instant,
}

struct BatchOffers {
    transactions: Vec<Offer>,
    votes: Vec<Offer>,
}

fn offer_batch(
    source: &mut Endpoint,
    batch: &Batch,
    post_release_lead: Option<Duration>,
    start: Instant,
    release: Instant,
    wait_for_gossip: Option<&mpsc::Receiver<()>>,
) -> Result<BatchOffers> {
    let mut offers = BatchOffers {
        transactions: Vec::new(),
        votes: Vec::new(),
    };
    if post_release_lead.is_none() {
        sleep_until(start);
        offers.transactions.push(Offer {
            plan: start,
            actual: Instant::now(),
        });
        source.send_transactions(&batch.transactions[0].packet)?;
    }
    for (index, vote) in batch.votes.iter().enumerate() {
        if index != 0
            && let Some(receipts) = wait_for_gossip
        {
            for _ in 0..SINKS {
                receipts
                    .recv_timeout(WAIT)
                    .context("Waiting for prior smoke gossip receipt")?;
            }
        }
        let plan = if let Some(lead) = post_release_lead.filter(|_| index > 0) {
            release + lead + POST_RELEASE_INTERVAL * u32::try_from(index - 1)?
        } else {
            start + VOTE_INTERVAL * u32::try_from(index)?
        };
        sleep_until(plan);
        if post_release_lead.is_some() {
            offers.transactions.push(Offer {
                plan,
                actual: Instant::now(),
            });
            source.send_transactions(&batch.transactions[index].packet)?;
        }
        offers.votes.push(Offer {
            plan,
            actual: Instant::now(),
        });
        source.send_vote(vote)?;
    }
    Ok(offers)
}

struct HealthyRead {
    kind: PacketType,
    index: usize,
    receipt: Instant,
}

fn read_healthy(
    sink: &mut Endpoint,
    group: &Batch,
    gossip_seen: Option<&mpsc::Sender<()>>,
) -> Result<Vec<HealthyRead>> {
    let mut votes = 0;
    let mut gossip = 0;
    let count = group.votes.len() + group.transactions.len();
    let mut reads = Vec::with_capacity(count);
    for _ in 0..count {
        let (receipt, kind, bytes) =
            sink.receive_one_of(&[PacketType::VotePacket, PacketType::TransactionPacket])?;
        let index = if kind == PacketType::VotePacket {
            let expected = group.votes.get(votes).context("Unexpected vote receipt")?;
            ensure!(
                bytes.as_ref() == expected.packet,
                "Vote bytes or order differ"
            );
            votes += 1;
            votes - 1
        } else {
            let expected = group
                .transactions
                .get(gossip)
                .context("Unexpected gossip receipt")?;
            ensure!(
                bytes.as_ref() == expected.packet,
                "Gossip bytes or order differ for member {gossip}: expected {} bytes, received {} bytes, decoded members {:?}",
                expected.packet.len(),
                bytes.len(),
                Rlp::new(&bytes)
                    .at(0)
                    .and_then(|members| members.item_count()),
            );
            if gossip + 1 < group.transactions.len()
                && let Some(seen) = gossip_seen
            {
                seen.send(()).context("Smoke producer stopped")?;
            }
            gossip += 1;
            gossip - 1
        };
        reads.push(HealthyRead {
            kind,
            index,
            receipt,
        });
    }
    ensure!(
        votes == group.votes.len() && gossip == group.transactions.len(),
        "Missing physical receipts"
    );
    Ok(reads)
}

fn check_healthy_writes(
    sink: usize,
    batch: &Batch,
    reads: Vec<HealthyRead>,
    offers: &BatchOffers,
    samples: Vec<WriteSample>,
    rows: &mut Vec<Row>,
) -> Result<()> {
    ensure!(
        samples.len() == reads.len(),
        "Healthy acknowledgments missing"
    );
    let mut previous_write = None;
    for (sample, read) in samples.into_iter().zip(reads) {
        let write = &sample.write.start;
        let kind = write.packet;
        ensure!(
            kind == read.kind,
            "Physical write and acknowledgment order differ"
        );
        let index = read.index;
        let (hash, packet, offer) = match kind {
            PacketType::VotePacket => {
                let expected = &batch.votes[index];
                ensure!(
                    write.object_hash == expected.hash.0,
                    "Vote acknowledgment hash differs"
                );
                (expected.hash, &expected.packet, offers.votes[index])
            }
            PacketType::TransactionPacket => {
                let expected = &batch.transactions[index];
                (expected.hash, &expected.packet, offers.transactions[index])
            }
            _ => anyhow::bail!("Unexpected healthy write"),
        };
        ensure!(write.bytes == packet.len(), "Unexpected healthy write size");
        ensure!(
            previous_write.is_none_or(|end| end <= write.started),
            "Physical writes overlapped for one exact session"
        );
        previous_write = Some(sample.write.completed);
        let timing = Timings {
            offer: offer.actual,
            receipt: read.receipt,
            sample,
        };
        timing.verify()?;
        rows.push(Row {
            destination: Destination::Healthy(sink),
            kind,
            index,
            hash,
            packet_hash: keccak256(packet),
            offer,
            timing,
            sync: None,
        });
    }
    Ok(())
}
