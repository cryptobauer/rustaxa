//! Measures eight-member transaction batches with controlled cache and pool state.

use super::*;
use crate::checks::check_nonce_order;
use crate::fixtures::SenderPhase;
use bytes::Bytes;
use rustaxa_consensus::consensus_application::TransactionVerificationCacheStats;
use rustaxa_execution::{
    ProductionApplication,
    production_owner::socket_host::benchmark::{BenchmarkAdmission, SinkSnapshot},
};

const CACHE_ENTRIES: u64 = 2_048;
const MIXED_KNOWN: usize = BATCH_SIZE / 2;

struct Member {
    bytes: Vec<u8>,
    sender: usize,
    nonce: u64,
}

#[derive(Default)]
struct TxTraffic {
    members: BTreeMap<H256, Member>,
    seeded: Vec<H256>,
    fresh: Vec<H256>,
    seed_packets: Vec<Bytes>,
    inputs: Vec<Input>,
}

// Vary only the transfer value on a collision. Sender order and nonces define the workload.
fn warm_transfer(
    occupancy: &mut BTreeMap<usize, usize>,
    cache_set: &impl Fn(&[u8]) -> usize,
    sign: impl Fn(u64) -> Result<Vec<u8>>,
) -> Result<Vec<u8>> {
    // Bound setup time if the cache layout can no longer hold the fixture.
    for value in 1..=256 {
        let bytes = sign(value)?;
        let residents = occupancy.entry(cache_set(&bytes)).or_default();
        if *residents < 2 {
            *residents += 1;
            return Ok(bytes);
        }
    }
    anyhow::bail!("Could not place a warm transfer after 256 signed variants")
}

impl TxTraffic {
    fn prepare(
        fixture: &Fixture,
        options: &Options,
        cache_set: impl Fn(&[u8]) -> usize,
    ) -> Result<Self> {
        let mut traffic = Self::default();
        let seed_groups = match options.case {
            Case::TxWarmKnown | Case::TxMixed => 1,
            Case::TxOverCapacityKnown => options.groups,
            _ => 0,
        };
        let seed_width = if options.case == Case::TxMixed {
            MIXED_KNOWN
        } else {
            BATCH_SIZE
        };
        let mut nonces = vec![0; options.senders];
        let mut warm_sets = BTreeMap::new();
        for _ in 0..seed_groups {
            let mut batch = Vec::with_capacity(seed_width);
            for position in 0..seed_width {
                let sender = if options.case == Case::TxMixed {
                    position * 2
                } else {
                    position
                } % options.senders;
                let bytes = if options.case == Case::TxWarmKnown {
                    warm_transfer(&mut warm_sets, &cache_set, |value| {
                        fixture.transaction_with_value(
                            SenderPhase::Measured,
                            sender,
                            nonces[sender],
                            value,
                        )
                    })?
                } else {
                    fixture.transaction_from(SenderPhase::Measured, sender, nonces[sender])?
                };
                let hash = traffic.insert(bytes, sender, &mut nonces[sender])?;
                batch.push(hash);
                traffic.seeded.push(hash);
            }
            traffic.seed_packets.push(traffic.packet(&batch));
        }
        for batch in 0..options.groups {
            let payload = match options.case {
                Case::TxWarmKnown => Bytes::copy_from_slice(&traffic.seed_packets[0]),
                Case::TxOverCapacityKnown => Bytes::copy_from_slice(&traffic.seed_packets[batch]),
                _ => {
                    let mut hashes = Vec::with_capacity(BATCH_SIZE);
                    for position in 0..BATCH_SIZE {
                        let hash = if options.case == Case::TxMixed && position % 2 == 0 {
                            traffic.seeded[position / 2]
                        } else {
                            let sender = position % options.senders;
                            let bytes = fixture.transaction_from(
                                SenderPhase::Measured,
                                sender,
                                nonces[sender],
                            )?;
                            let hash = traffic.insert(bytes, sender, &mut nonces[sender])?;
                            traffic.fresh.push(hash);
                            hash
                        };
                        hashes.push(hash);
                    }
                    traffic.packet(&hashes)
                }
            };
            traffic.inputs.push(Input {
                kind: TRANSACTION,
                batch,
                payload,
            });
        }
        Ok(traffic)
    }

    fn insert(&mut self, bytes: Vec<u8>, sender: usize, nonce: &mut u64) -> Result<H256> {
        let hash = keccak256(&bytes);
        ensure!(
            self.members
                .insert(
                    hash,
                    Member {
                        bytes,
                        sender,
                        nonce: *nonce
                    }
                )
                .is_none(),
            "Duplicate signed transaction in the diagnostic fixture"
        );
        *nonce += 1;
        Ok(hash)
    }

    fn packet(&self, hashes: &[H256]) -> Bytes {
        let members = hashes
            .iter()
            .map(|hash| self.members[hash].bytes.clone())
            .collect::<Vec<_>>();
        Bytes::from(transaction_packet(&members, &[]))
    }

    fn digest(&self) -> H256 {
        let mut bytes = Vec::new();
        for payload in self
            .seed_packets
            .iter()
            .chain(self.inputs.iter().map(|input| &input.payload))
        {
            bytes.extend_from_slice(&(payload.len() as u64).to_le_bytes());
            bytes.extend_from_slice(payload);
        }
        keccak256(&bytes)
    }
}

pub(super) fn run(
    mut row: Value,
    application: &ProductionApplication,
    fixture: &Fixture,
    options: &Options,
    pipeline: &Pipeline,
    sink: &BenchmarkSink,
    collector: Option<&PacketCollector>,
) -> Result<Value> {
    let client = application.network_client();
    let mut traffic = TxTraffic::prepare(fixture, options, |bytes| {
        client.transaction_verification_cache_set(bytes)
    })?;
    row["fixture_keccak256"] = json!(format!("{:#x}", traffic.digest()));
    let first = traffic
        .inputs
        .first()
        .context("Missing transaction fixture packet")?;
    let packet = rlp::Rlp::new(&first.payload);
    let senders = packet
        .at(0)?
        .iter()
        .map(|member| {
            traffic
                .members
                .get(&keccak256(member.as_raw()))
                .map(|signed| signed.sender)
                .context("Missing signed fixture member")
        })
        .collect::<Result<Vec<_>>>()?;
    row["first_batch_sender_indices"] = json!(senders);
    row["input_backing_payload_bytes"] = json!(
        traffic
            .inputs
            .iter()
            .map(|input| input.payload.len())
            .sum::<usize>()
    );
    let seed = if traffic.seed_packets.is_empty() {
        None
    } else {
        let peer = pipeline.add_peer(node(2))?;
        seed_transactions(pipeline, &peer, &traffic)?;
        Some(peer)
    };
    let source = pipeline.add_peer(node(1))?;
    let targets = (0..options.sinks)
        .map(|index| pipeline.add_peer(node(index as u8 + 16)))
        .collect::<Result<Vec<_>>>()?;
    let baseline = pipeline.barrier(false)?;
    ensure!(
        baseline.gossip_passes == 0,
        "Periodic gossip changed the diagnostic setup"
    );
    sink.reset();
    let before_cache = client.transaction_verification_cache_stats();
    let before_cost = pipeline.transaction_cost_report()?;
    let mut phase = offer(
        pipeline,
        std::slice::from_ref(&source),
        std::mem::take(&mut traffic.inputs),
        options,
        &AtomicU64::new(baseline.dispatched),
    )?;
    let admission = pipeline.barrier(false)?;
    let after_cache = client.transaction_verification_cache_stats();
    if let Some((after, before)) = pipeline.transaction_cost_report()?.zip(before_cost) {
        row["transaction_cost_report"] = after.since(&before).to_json();
    }
    let batches = options.groups as u64;
    let offered_members = batches * BATCH_SIZE as u64;
    let new = traffic.fresh.len() as u64;
    let known = offered_members - new;
    let mut counts = std::array::from_fn(|_| Admission::default());
    counts[usize::from(u8::from(TRANSACTION))] = phase.aggregate();
    let ingress = phase.aggregate();
    ensure!(
        ingress.offered == batches
            && ingress.queued == batches
            && admission.dispatch_errors == baseline.dispatch_errors
            && admission.gossip_passes == baseline.gossip_passes,
        "Transaction diagnostic lost packets or ran periodic gossip during admission"
    );
    let terminal = check_terminal_outcomes(&baseline, &admission, &counts, false)?;
    ensure!(
        cohort::member_outcomes(&baseline, &admission) == (new, known, 0),
        "Transaction terminal member counts differ from the diagnostic fixture"
    );
    ensure!(
        phase.observations_before_start.is_empty(),
        "Unexpected observations before transaction measurement"
    );
    check_observations(&pipeline.take_observations()?, &traffic.fresh)?;
    let cache = cache_report(options.case, before_cache, after_cache, offered_members)?;
    for hash in traffic.members.keys() {
        ensure!(
            pipeline.peer_knows_transaction(source.peer(), hash.0)?,
            "Measured source is missing a transaction-known mark"
        );
    }
    let delivery = pipeline.barrier_with_gossip(traffic.members.len().div_ceil(500))?;
    for checkpoint in [&admission, &delivery] {
        ensure!(
            checkpoint.queued == 0
                && checkpoint.outstanding_slots == 0
                && checkpoint.outstanding_bytes == 0,
            "Transaction diagnostic left packet reservations"
        );
    }
    ensure!(
        delivery.dispatched == admission.dispatched && pipeline.take_observations()?.is_empty(),
        "Gossip changed transaction admission"
    );
    let snapshot = sink.snapshot();
    let full_relays = verify_delivery(pipeline, &snapshot, &traffic, &targets, seed.as_ref())?;
    let finalized = application
        .query_client()
        .consensus_live_status()?
        .finalized_chain_size;
    ensure!(finalized == 0, "Transaction diagnostics finalized a period");
    pipeline.stop();

    let elapsed = since(phase.start, admission.at);
    let cpu_delta = |before: &PipelineCheckpoint, after: &PipelineCheckpoint| {
        after
            .scheduler_cpu_ns
            .zip(before.scheduler_cpu_ns)
            .map(|(after, before)| after - before)
    };
    let cpu = cpu_delta(&baseline, &admission);
    let processing = cpu
        .zip(phase.cpu_ns())
        .map(|(scheduler, producers)| scheduler + producers);
    row["offered_load_window"] = phase.report();
    row["completion"] = json!({
        "admission_elapsed_ns": elapsed,
        "ingress": ingress.report(elapsed),
        "dispatched_packets": batches,
        "terminal_outcomes_by_wire_kind": terminal,
        "scheduler_thread_admission_cpu_ns": cpu,
        "scheduler_cpu_ns_per_dispatched_packet": per_item(cpu, batches),
        "processing_thread_cpu_ns": processing,
        "scheduler_thread_delivery_cpu_ns": cpu_delta(&admission, &delivery),
        "queued_packets": delivery.queued,
        "outstanding_packet_slots": delivery.outstanding_slots,
        "outstanding_payload_bytes": delivery.outstanding_bytes,
    });
    row["useful_work"] = json!({
        "offered_transaction_packet_members": offered_members,
        "new_transaction_packet_members": new,
        "known_transaction_packet_members": known,
        "other_transaction_packet_members": 0,
        "seeded_transaction_members": traffic.seeded.len(),
        "new_transaction_packet_members_per_second": rate(new, elapsed),
        "acknowledged_transaction_members": full_relays,
        "finalized_period": finalized,
        "finalized_transfers": 0,
    });
    row["transaction_verification_cache"] = cache;
    results::add_allocations(&mut row, &baseline, &admission, Some(&delivery));
    row["memory_sink"] = results::sink(&snapshot, phase.start);
    if let Some(collector) = collector {
        row["packet_collector_including_setup"] = results::collector(collector.snapshot());
        row["dispatch_cost_by_wire_kind"] = results::dispatch_cost(&baseline, &admission);
    }
    Ok(row)
}

fn seed_transactions(
    pipeline: &Pipeline,
    source: &BenchmarkIngress,
    traffic: &TxTraffic,
) -> Result<()> {
    let before = pipeline.barrier(false)?;
    for chunk in traffic.seed_packets.chunks(16) {
        for payload in chunk {
            ensure!(
                source.submit(TRANSACTION, payload.clone()) == BenchmarkAdmission::Queued,
                "Could not queue a diagnostic seed packet"
            );
        }
        pipeline.barrier(false)?;
    }
    let after = pipeline.barrier(false)?;
    ensure!(
        after.dispatched - before.dispatched == traffic.seed_packets.len() as u64
            && after.dispatch_errors == before.dispatch_errors
            && cohort::member_outcomes(&before, &after) == (traffic.seeded.len() as u64, 0, 0),
        "Transaction diagnostic seed packets did not enter the pool"
    );
    check_observations(&pipeline.take_observations()?, &traffic.seeded)
}

fn check_observations(observations: &[NetworkObservation], expected: &[H256]) -> Result<()> {
    ensure!(
        observations.len() == expected.len()
            && observations.iter().zip(expected).all(|(observation, expected)| {
                matches!(observation, NetworkObservation::Transaction(hash) if *hash == expected.0)
            }),
        "Transaction observations differ from signed members or their admission order"
    );
    Ok(())
}

fn cache_report(
    case: Case,
    before: TransactionVerificationCacheStats,
    after: TransactionVerificationCacheStats,
    offered_members: u64,
) -> Result<Value> {
    let hits = after.hits - before.hits;
    let misses = after.misses - before.misses;
    let evictions = after.evictions - before.evictions;
    ensure!(
        hits + misses == offered_members,
        "Cache lookups differ from admitted members"
    );
    match case {
        Case::TxWarmKnown => ensure!(
            hits == offered_members && evictions == 0,
            "Warm diagnostic lost a preseeded member"
        ),
        Case::TxOverCapacityKnown => ensure!(
            misses >= offered_members - CACHE_ENTRIES && evictions > 0,
            "Over-capacity diagnostic did not exercise cache eviction"
        ),
        Case::TxFresh => ensure!(
            misses == offered_members,
            "Fresh diagnostic unexpectedly hit the cache"
        ),
        _ => (),
    }
    Ok(json!({
        "hits": hits,
        "misses": misses,
        "evictions": evictions,
        "retained_entries_before": before.retained_entries,
        "retained_entries_after": after.retained_entries,
        "retained_bytes_before": before.retained_bytes,
        "retained_bytes_after": after.retained_bytes,
        "slot_table_bytes": after.table_bytes,
    }))
}

fn verify_delivery(
    pipeline: &Pipeline,
    snapshot: &SinkSnapshot,
    traffic: &TxTraffic,
    targets: &[BenchmarkIngress],
    seed: Option<&BenchmarkIngress>,
) -> Result<u64> {
    let packets = snapshot
        .packets
        .as_ref()
        .context("Missing exact transaction capture")?;
    ensure!(
        snapshot.total.failed == 0,
        "Transaction gossip had writer failures"
    );
    let targets = targets
        .iter()
        .chain(seed)
        .map(BenchmarkIngress::peer)
        .collect::<Vec<_>>();
    let mut delivered = vec![BTreeSet::new(); targets.len()];
    let mut nonces = vec![BTreeMap::new(); targets.len()];
    for packet in packets {
        if packet.kind == PacketType::StatusPacket {
            continue;
        }
        ensure!(
            packet.kind == TRANSACTION,
            "Unexpected packet during transaction gossip"
        );
        let target = targets.iter().position(|peer| **peer == packet.peer).context("Transaction gossip went to an unexpected session or returned to the measured source")?;
        let envelope = rlp::Rlp::new(&packet.payload);
        ensure!(
            envelope.item_count()? == 2,
            "Unexpected transaction gossip envelope"
        );
        let members = envelope.at(0)?;
        let advertised = envelope.at(1)?.as_list::<H256>()?;
        ensure!(
            members.item_count()? <= 500
                && advertised.len() <= 5_000
                && advertised
                    .iter()
                    .all(|hash| traffic.members.contains_key(hash)),
            "Unexpected transaction members or advertised hashes"
        );
        let mut canonical = Vec::new();
        for member in members.iter() {
            let hash = keccak256(member.as_raw());
            let signed = traffic
                .members
                .get(&hash)
                .context("Unrecognized relayed transaction")?;
            ensure!(
                signed.bytes == member.as_raw() && delivered[target].insert(hash),
                "Changed or duplicate transaction relay"
            );
            check_nonce_order(
                nonces[target].entry(signed.sender).or_default(),
                signed.nonce,
            )?;
            canonical.push(signed.bytes.clone());
        }
        ensure!(
            (!canonical.is_empty() || !advertised.is_empty())
                && transaction_packet(&canonical, &advertised) == packet.payload,
            "Transaction gossip changed canonical packet bytes"
        );
    }

    let all = traffic.members.keys().copied().collect::<BTreeSet<_>>();
    let fresh = traffic.fresh.iter().copied().collect::<BTreeSet<_>>();
    for (target, delivered) in targets.iter().zip(&delivered) {
        let expected = if seed.is_some_and(|seed| *target == seed.peer()) {
            &fresh
        } else {
            &all
        };
        ensure!(
            delivered == expected,
            "Transaction relay membership differs from source or sink knowledge"
        );
        for hash in &all {
            ensure!(
                pipeline.peer_knows_transaction(target, hash.0)?,
                "Gossip left a peer-known mark unset"
            );
        }
    }
    Ok(delivered.iter().map(|hashes| hashes.len() as u64).sum())
}

#[cfg(test)]
mod tests {
    #[test]
    fn warm_fixture_replaces_a_third_member_in_the_same_set() -> anyhow::Result<()> {
        use super::{BTreeMap, warm_transfer};

        let mut occupancy = BTreeMap::new();
        let mut batch = Vec::new();
        for nonce in 0..8_u8 {
            let bytes = warm_transfer(&mut occupancy, &|bytes| usize::from(bytes[1]), |value| {
                Ok(vec![nonce, u8::try_from(value)?])
            })?;
            batch.push(bytes);
        }
        assert_eq!(
            batch,
            [
                [0, 1],
                [1, 1],
                [2, 2],
                [3, 2],
                [4, 3],
                [5, 3],
                [6, 4],
                [7, 4]
            ]
        );
        Ok(())
    }
}
