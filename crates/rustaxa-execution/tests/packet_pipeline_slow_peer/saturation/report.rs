//! Reports paired physical delivery and native acknowledgment times.

use super::*;

pub(super) struct SyncRead {
    pub(super) offer: Instant,
    pub(super) pending: Instant,
    pub(super) readable_bytes: usize,
    pub(super) read_start: Instant,
    pub(super) receipt: Instant,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Destination {
    Sync(usize),
    Healthy(usize),
}

pub(super) struct Row {
    pub(super) destination: Destination,
    pub(super) kind: PacketType,
    pub(super) index: usize,
    pub(super) hash: H256,
    pub(super) packet_hash: H256,
    pub(super) offer: Offer,
    pub(super) timing: Timings,
    pub(super) sync: Option<SyncRead>,
}

pub(super) struct Group {
    pub(super) rows: Vec<Row>,
    pub(super) queued_jobs: usize,
    pub(super) queued_bytes: usize,
    pub(super) paced_start: Instant,
    pub(super) planned_release: Instant,
    pub(super) post_release_lead: Option<Duration>,
    pub(super) blocked: Vec<(Instant, Instant)>,
}

pub(super) struct Arm {
    pub(super) groups: Vec<Group>,
    pub(super) clock: Instant,
    pub(super) elapsed: Duration,
    pub(super) cpu: Duration,
    pub(super) sessions: BTreeMap<NodeId, u64>,
}

impl Arm {
    pub(super) fn print(&self, reader: &str, sessions: usize, fixture_hash: H256) -> [u128; 2] {
        let rows = || self.groups.iter().flat_map(|group| &group.rows);
        let summary = |kind, sink| {
            let mut ns = rows()
                .filter(|row| row.kind == kind && row.destination == Destination::Healthy(sink))
                .map(|row| (row.timing.receipt - row.timing.offer).as_nanos())
                .collect::<Vec<_>>();
            ns.sort_unstable();
            (
                ns.len(),
                ns[ns.len().div_ceil(2) - 1],
                ns[(ns.len() * 99).div_ceil(100) - 1],
                ns[ns.len() - 1],
            )
        };
        let (votes, vote_p50, vote_p99, vote_max) = summary(PacketType::VotePacket, 0);
        let (gossip, gossip_p50, gossip_p99, gossip_max) =
            summary(PacketType::TransactionPacket, 1);
        let sync_bytes: usize = rows()
            .filter(|row| row.sync.is_some())
            .map(|row| row.timing.sample.write.start.bytes)
            .sum();
        let fallback = rows()
            .filter(|row| row.sync.is_some() && !row.timing.sample.write.deferred)
            .count();
        let max_pending_bytes = self
            .groups
            .iter()
            .map(|group| group.queued_bytes)
            .max()
            .unwrap_or(0);
        println!(
            "reader={reader} sessions={sessions} fixture_hash={fixture_hash:#x} groups={} votes={votes} gossip={gossip} sync_bytes={sync_bytes} synchronous_fallbacks={fallback} max_pending_bytes={max_pending_bytes} vote_p50_ns={vote_p50} vote_p99_ns={vote_p99} vote_max_ns={vote_max} gossip_p50_ns={gossip_p50} gossip_p99_ns={gossip_p99} gossip_max_ns={gossip_max} cpu_ns={} elapsed_ns={}",
            self.groups.len(),
            self.cpu.as_nanos(),
            self.elapsed.as_nanos(),
        );
        [vote_p99, gossip_p99]
    }

    pub(super) fn print_sweep(&self, reader: &str, sessions: usize) {
        for (kind, name) in [
            (PacketType::VotePacket, "vote"),
            (PacketType::TransactionPacket, "gossip"),
        ] {
            for (index, stratum) in [(0, "all"), (1, "scheduled_overlap"), (2, "post_release")] {
                let mut actual = Vec::new();
                let mut planned = Vec::new();
                let mut blocked_offers = 0;
                for group in &self.groups {
                    for row in &group.rows {
                        if row.kind != kind || row.destination != Destination::Healthy(0) {
                            continue;
                        }
                        let overlap = row.offer.plan < group.planned_release;
                        if (index == 1 && !overlap) || (index == 2 && overlap) {
                            continue;
                        }
                        let receipt = row.timing.receipt;
                        actual.push((receipt - row.offer.actual).as_nanos());
                        planned.push((receipt - row.offer.plan).as_nanos());
                        blocked_offers += usize::from(group.blocked_at(row.offer.actual));
                    }
                }
                actual.sort_unstable();
                planned.sort_unstable();
                let count = actual.len();
                let p99 = (count * 99).div_ceil(100) - 1;
                println!(
                    "reader={reader} sessions={sessions} kind={name} stratum={stratum} distinct_receipts={count} blocked_offers={blocked_offers} actual_p99_ns={} planned_p99_ns={}",
                    actual[p99], planned[p99],
                );
            }
        }
        let max_jobs = self
            .groups
            .iter()
            .map(|group| group.queued_jobs)
            .max()
            .unwrap_or(0);
        println!("reader={reader} sessions={sessions} max_barrier_jobs={max_jobs} drain=complete");
    }

    pub(super) fn write_csv(&self, path: &Path, fixture_hash: H256, sweep: bool) -> Result<()> {
        let mut file = BufWriter::new(File::create_new(path)?);
        write!(
            file,
            "group,kind,destination,member,fixture_hash,object_hash,peer,source_id,effect_id,payload_bytes,deferred,barrier_jobs,barrier_bytes,readable_bytes,pending_ns,read_start_ns,paced_start_ns,offer_ns,write_start_ns,write_complete_ns,receipt_ns,ack_ns"
        )?;
        if sweep {
            write!(
                file,
                ",packet_hash,session,planned_offer_ns,planned_release_ns,scheduled_overlap,blocked_at_offer,offer_schedule,deferred_job_limit"
            )?;
        }
        writeln!(file)?;
        let ns = |instant: Instant| (instant - self.clock).as_nanos();
        for (index, group) in self.groups.iter().enumerate() {
            for row in &group.rows {
                let timing = &row.timing;
                let write = &timing.sample.write;
                let start = &write.start;
                let (role, destination) = match row.destination {
                    Destination::Sync(index) => ("sync", index),
                    Destination::Healthy(index) => ("healthy", index),
                };
                let kind = match row.kind {
                    PacketType::PbftSyncPacket => "sync",
                    PacketType::VotePacket => "vote",
                    _ => "gossip",
                };
                let (pending, read_start, readable) = row.sync.as_ref().map_or((0, 0, 0), |read| {
                    (ns(read.pending), ns(read.read_start), read.readable_bytes)
                });
                write!(
                    file,
                    "{index},{kind},{role}{destination},{},{fixture_hash:#x},{:#x},{:#x},{},{},{},{},{},{},{readable},{pending},{read_start},{},{},{},{},{},{}",
                    row.index,
                    row.hash,
                    start.target.0,
                    start.source_id,
                    start.effect_id,
                    start.bytes,
                    write.deferred,
                    group.queued_jobs,
                    group.queued_bytes,
                    ns(group.paced_start),
                    ns(timing.offer),
                    ns(start.started),
                    ns(write.completed),
                    ns(timing.receipt),
                    ns(timing.sample.acknowledged),
                )?;
                if sweep {
                    let schedule = if group.post_release_lead == Some(POST_RELEASE_LEAD) {
                        "fixed-ready-5"
                    } else {
                        "fixed-ready-5-fragment-lead"
                    };
                    write!(
                        file,
                        ",{:#x},{},{},{},{},{},{schedule},{}",
                        row.packet_hash,
                        self.sessions
                            .get(&start.target)
                            .context("Missing peer session")?,
                        ns(row.offer.plan),
                        ns(group.planned_release),
                        row.offer.plan < group.planned_release,
                        group.blocked_at(row.offer.actual),
                        MAX_DEFERRED_SYNC_WRITES,
                    )?;
                }
                writeln!(file)?;
            }
        }
        file.flush()?;
        Ok(())
    }
}

impl Group {
    fn blocked_at(&self, offer: Instant) -> bool {
        self.blocked
            .iter()
            .any(|(start, end)| (*start..*end).contains(&offer))
    }
}
