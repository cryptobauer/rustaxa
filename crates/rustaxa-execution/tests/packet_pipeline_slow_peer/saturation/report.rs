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
    pub(super) timing: Timings,
    pub(super) sync: Option<SyncRead>,
}

pub(super) struct Group {
    pub(super) rows: Vec<Row>,
    pub(super) queued_jobs: usize,
    pub(super) queued_bytes: usize,
    pub(super) paced_start: Instant,
}

pub(super) struct Arm {
    pub(super) groups: Vec<Group>,
    pub(super) clock: Instant,
    pub(super) elapsed: Duration,
    pub(super) cpu: Duration,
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

    pub(super) fn write_csv(&self, path: &Path, fixture_hash: H256) -> Result<()> {
        let mut file = BufWriter::new(File::create_new(path)?);
        writeln!(
            file,
            "group,kind,destination,member,fixture_hash,object_hash,peer,source_id,effect_id,payload_bytes,deferred,barrier_jobs,barrier_bytes,readable_bytes,pending_ns,read_start_ns,paced_start_ns,offer_ns,write_start_ns,write_complete_ns,receipt_ns,ack_ns"
        )?;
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
                writeln!(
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
            }
        }
        file.flush()?;
        Ok(())
    }
}
