//! Measures exact DAG replays and fresh DAG blocks with live dependencies.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::atomic::AtomicU64,
};

use anyhow::{Context, Result, ensure};
use bytes::Bytes;
use ethereum_types::H256;
use rustaxa_execution::{
    ProductionApplication,
    production_owner::socket_host::benchmark::{BenchmarkAdmission, SinkSnapshot},
};
use rustaxa_network::peers::PeerRef;
use rustaxa_types::{DagBlock, codec::rlp::dag::DagBlockRlp};

use crate::fixtures::{DagFixture, dag_packet};

use super::*;

const ATTACHED: usize = BATCH_SIZE / 2;
const CLUSTER_SIZE: usize = 16;
const MAX_PACKET_BYTES: usize = 20 * 1024;
const SOURCE_COUNT: usize = 2;

struct Block {
    signed: DagFixture,
    transactions: Vec<Vec<u8>>,
    relay: Vec<u8>,
}

struct DagTraffic {
    blocks: Vec<Block>,
    setup: Vec<Bytes>,
    measured: Vec<Input>,
    digest: H256,
}

impl DagTraffic {
    fn prepare(fixture: &Fixture, options: &Options) -> Result<Self> {
        let repeated = options.case == Case::DagRepeated;
        let mut blocks = Vec::<Block>::with_capacity(options.unique_groups);
        let mut setup = Vec::new();
        let mut fixture_bytes = Vec::new();
        for index in 0..options.unique_groups {
            let position = index % CLUSTER_SIZE;
            let (level, pivot, tips) = if position < 2 {
                (1, fixture.genesis_pivot(), Vec::new())
            } else {
                let tips = (position == 2)
                    .then(|| blocks[index - 2].signed.hash)
                    .into_iter()
                    .collect();
                (position as u64, blocks[index - 1].signed.hash, tips)
            };
            let transactions = if repeated {
                Vec::new()
            } else {
                (index * BATCH_SIZE..(index + 1) * BATCH_SIZE)
                    .map(|nonce| fixture.transaction(nonce as u64))
                    .collect::<Result<Vec<_>>>()?
            };
            let signed = fixture.dag_with_proposer(
                index % fixture.dag_proposer_count(),
                (pivot, level, tips),
                TIMESTAMP + index as u64,
                &transactions,
                transactions.len().min(ATTACHED),
            )?;
            let relay = dag_packet(&signed.block_rlp, &transactions);
            ensure!(
                signed.packet.len() <= MAX_PACKET_BYTES && relay.len() <= MAX_PACKET_BYTES,
                "DAG fixture packet exceeds the 20 KiB payload cap"
            );
            for packet in [&signed.packet, &relay] {
                fixture_bytes.extend_from_slice(&(packet.len() as u64).to_le_bytes());
                fixture_bytes.extend_from_slice(packet);
            }
            if !repeated {
                setup.push(Bytes::from(transaction_packet(
                    &transactions[ATTACHED..],
                    &[],
                )));
            }
            blocks.push(Block {
                signed,
                transactions,
                relay,
            });
        }
        let measured = (0..options.groups * options.copies)
            .map(|index| {
                let batch = if repeated { 0 } else { index / options.copies };
                Input {
                    kind: DAG,
                    batch,
                    payload: Bytes::copy_from_slice(&blocks[batch].signed.packet),
                }
            })
            .collect();
        Ok(Self {
            blocks,
            setup,
            measured,
            digest: keccak256(&fixture_bytes),
        })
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
    let mut traffic = DagTraffic::prepare(fixture, options)?;
    let backing_bytes = traffic
        .measured
        .iter()
        .map(|input| input.payload.len())
        .sum::<usize>();
    let sources = (0..SOURCE_COUNT)
        .map(|index| pipeline.add_peer(node(index as u8 + 1)))
        .collect::<Result<Vec<_>>>()?;
    let targets = (0..options.sinks)
        .map(|index| {
            pipeline
                .add_peer(node(index as u8 + 16))
                .map(|ingress| ingress.peer().clone())
        })
        .collect::<Result<Vec<_>>>()?;
    seed_referenced_transactions(pipeline, &sources[0], &traffic)?;
    let baseline = pipeline.barrier(false)?;
    sink.reset();

    let mut phase = offer(
        pipeline,
        &sources,
        std::mem::take(&mut traffic.measured),
        options,
        &AtomicU64::new(baseline.dispatched),
    )?;
    let admission = pipeline.barrier(false)?;
    let snapshot = sink.snapshot();
    let observed = pipeline.take_observations()?;
    let offered = (options.groups * options.copies) as u64;
    let accepted = traffic.blocks.len() as u64;
    let duplicates = offered - accepted;
    let source_known_effects =
        admission.dag_source_known_effects - baseline.dag_source_known_effects;
    ensure!(
        source_known_effects == offered,
        "DAG source-known effects differ from accepted blocks and duplicates"
    );
    let dispatch = admission.dispatched - baseline.dispatched;
    let ingress = phase.aggregate();
    ensure!(
        ingress.offered == offered && ingress.queued == offered && dispatch == offered,
        "DAG fixture ingress or dispatch count differs from offered packets"
    );
    ensure!(
        admission.dispatch_errors == baseline.dispatch_errors
            && admission.queued == 0
            && admission.outstanding_slots == 0
            && admission.outstanding_bytes == 0,
        "DAG fixture left errors or packet reservations"
    );
    ensure!(
        admission.gossip_passes == baseline.gossip_passes,
        "Periodic gossip changed the DAG fixture peer state"
    );
    for &outcome in PacketOutcome::all() {
        let expected = match outcome {
            PacketOutcome::DomainAccepted => accepted,
            PacketOutcome::DomainDuplicate => duplicates,
            _ => 0,
        };
        let count = admission.terminal_outcomes.terminal(DAG, outcome)
            - baseline.terminal_outcomes.terminal(DAG, outcome);
        ensure!(
            count == expected,
            "DAG outcome {outcome:?} is {count}, expected {expected}"
        );
    }
    ensure!(
        phase.observations_before_start.is_empty() && observed.len() == traffic.blocks.len(),
        "DAG admission observation count differs from the fixture"
    );

    let targets = targets
        .iter()
        .chain([sources[1].peer()])
        .collect::<Vec<_>>();
    let delivery = verify_delivery(
        &traffic,
        pipeline,
        &snapshot,
        sources[0].peer(),
        &targets,
        &phase,
    )?;
    let query = application.query_client();
    let mut stored_bytes = Vec::new();
    for (observation, block) in observed.iter().zip(&traffic.blocks) {
        ensure!(
            matches!(observation, NetworkObservation::Dag(bytes) if *bytes == block.signed.block_rlp),
            "DAG admission changed block bytes or dependency order"
        );
        let stored = query.dag_block_by_hash(block.signed.hash.0)?;
        ensure!(
            stored.found && stored.block_rlp == block.signed.block_rlp,
            "DAG storage changed canonical block bytes"
        );
        stored_bytes.extend_from_slice(&(stored.block_rlp.len() as u64).to_le_bytes());
        stored_bytes.extend_from_slice(&stored.block_rlp);
        for transaction in &block.transactions {
            let view = query.transaction_by_hash(keccak256(transaction).0)?;
            ensure!(
                view.found && view.transaction_rlp == *transaction,
                "DAG storage did not resolve a canonical transaction reference"
            );
            stored_bytes.extend_from_slice(&(view.transaction_rlp.len() as u64).to_le_bytes());
            stored_bytes.extend_from_slice(&view.transaction_rlp);
        }
    }
    let finalized_period = query.consensus_live_status()?.finalized_chain_size;
    ensure!(finalized_period == 0, "Unexpected finalized period");
    let elapsed = since(phase.start, admission.at);
    let offers = &phase.producers[0].offered_at;
    let first_to_last_unique_offer = since(
        offers[0].1,
        offers[(traffic.blocks.len() - 1) * options.copies].1,
    );
    let mut offer_window = phase.report();
    offer_window["unique_dag_blocks_offered"] = json!(accepted);
    offer_window["unique_dag_blocks_per_second"] =
        json!(rate(accepted - 1, first_to_last_unique_offer));
    let cpu = admission
        .scheduler_cpu_ns
        .zip(baseline.scheduler_cpu_ns)
        .map(|(after, before)| after - before);
    let processing = cpu
        .zip(phase.cpu_ns())
        .map(|(scheduler, producers)| scheduler + producers);
    let resolved = traffic
        .blocks
        .iter()
        .map(|block| block.transactions.len())
        .sum::<usize>();
    row["fixture_keccak256"] = json!(format!("{:#x}", traffic.digest));
    row["input_backing_payload_bytes"] = json!(backing_bytes);
    row["offered_load_window"] = offer_window;
    row["completion"] = json!({
        "admission_elapsed_ns": elapsed,
        "drain_after_last_offer_ns": since(phase.end().end, admission.at),
        "ingress": ingress.report(elapsed),
        "dispatched_packets": dispatch,
        "dispatched_packets_per_second": rate(dispatch, elapsed),
        "terminal_outcomes": {"domain_accepted": accepted, "domain_duplicate": duplicates},
        "scheduler_thread_admission_cpu_ns": cpu,
        "scheduler_cpu_ns_per_dispatched_packet": per_item(cpu, dispatch),
        "processing_thread_cpu_ns": processing,
        "queued_packets": admission.queued,
        "outstanding_packet_slots": admission.outstanding_slots,
        "outstanding_payload_bytes": admission.outstanding_bytes,
    });
    row["useful_work"] = json!({
        "committed_dag_blocks": accepted,
        "committed_dag_blocks_per_second": rate(accepted, elapsed),
        "scheduler_cpu_ns_per_committed_dag_block": per_item(cpu, accepted),
        "processing_cpu_ns_per_committed_dag_block": per_item(processing, accepted),
        "stored_block_and_transaction_keccak256": format!("{:#x}", keccak256(&stored_bytes)),
        "duplicate_dag_packets": duplicates,
        "source_known_block_effects": source_known_effects,
        "transaction_reference_counts_source": "fixture",
        "resolved_transaction_references": resolved,
        "attached_transaction_references": resolved - traffic.setup.len() * ATTACHED,
        "locally_resolved_transaction_references": traffic.setup.len() * ATTACHED,
        "finalized_period": finalized_period,
        "finalized_transfers": 0,
        "delivery": delivery,
    });
    results::add_allocations(&mut row, &baseline, &admission, None);
    row["memory_sink"] = results::sink(&snapshot, phase.start);
    row["packet_collector"] = collector
        .map(PacketCollector::snapshot)
        .map(results::collector)
        .unwrap_or(Value::Null);
    if options.collector {
        row["dispatch_cost_by_wire_kind"] = results::dispatch_cost(&baseline, &admission);
    }
    results::add_dag_cost_report(&mut row, pipeline)?;
    if let Some(report) = pipeline.dag_cost_report()? {
        row["dag_runtime_work"] = json!(
            report
                .work_rows()
                .map(|(outcome, work, count)| {
                    json!({"outcome": outcome, "work": work, "count": count})
                })
                .collect::<Vec<_>>()
        );
    }
    if fixture.dag_proposer_count() > 1 {
        let mut proposers = BTreeMap::new();
        for (index, block) in traffic.blocks.iter().enumerate() {
            let expected = fixture.dag_proposer_address(index % fixture.dag_proposer_count());
            let author = DagBlock::try_from(DagBlockRlp::new(&block.signed.block_rlp))?
                .recover_sender()
                .context("Missing signed fixture proposer")?;
            ensure!(
                author == expected,
                "DAG fixture proposer differs from the planned signer"
            );
            *proposers.entry(format!("{author:#x}")).or_insert(0_u64) += 1;
        }
        ensure!(
            proposers.len() == fixture.dag_proposer_count(),
            "DAG fixture did not exercise all configured proposers"
        );
        row["dag_proposer_blocks"] = json!(proposers);
        row["aged_dag_replay"] = verify_aged_replay(pipeline, sink, &traffic)?;
    }
    pipeline.stop();
    Ok(row)
}

fn verify_aged_replay(
    pipeline: &Pipeline,
    sink: &BenchmarkSink,
    traffic: &DagTraffic,
) -> Result<Value> {
    let block = &traffic.blocks[0];
    let source = pipeline.add_peer(node(8))?;
    let baseline = pipeline.barrier(false)?;
    sink.reset();
    ensure!(
        !pipeline.peer_knows_dag(source.peer(), block.signed.hash.0)?,
        "Replay source knows the block before delivery"
    );
    let start = std::time::Instant::now();
    ensure!(
        matches!(
            source.submit(DAG, Bytes::copy_from_slice(&block.signed.packet)),
            BenchmarkAdmission::Queued
        ),
        "Could not queue aged DAG replay"
    );
    let completed = pipeline.barrier(false)?;
    ensure!(
        completed.outstanding_slots == 0
            && completed.outstanding_bytes == 0
            && completed.dispatched == baseline.dispatched + 1
            && completed.dispatch_errors == baseline.dispatch_errors
            && completed
                .terminal_outcomes
                .terminal(DAG, PacketOutcome::DomainDuplicate)
                == baseline
                    .terminal_outcomes
                    .terminal(DAG, PacketOutcome::DomainDuplicate)
                    + 1
            && completed.dag_source_known_effects == baseline.dag_source_known_effects + 1
            && pipeline.take_observations()?.is_empty()
            && pipeline.peer_knows_dag(source.peer(), block.signed.hash.0)?,
        "Aged DAG replay changed terminal, source knowledge, observation, or drain"
    );
    let snapshot = sink.snapshot();
    ensure!(
        snapshot.total.failed == 0
            && snapshot
                .packets
                .context("Missing replay captures")?
                .iter()
                .all(|packet| { packet.kind == PacketType::StatusPacket }),
        "Aged DAG replay issued a relay or repair request"
    );
    Ok(json!({
        "block_hash": format!("{:#x}", block.signed.hash),
        "intervening_fresh_blocks": traffic.blocks.len() - 1,
        "domain_duplicate": 1,
        "source_known_block_effects": 1,
        "wall_ns": since(start, completed.at),
        "scheduler_cpu_ns": completed
            .scheduler_cpu_ns
            .zip(baseline.scheduler_cpu_ns)
            .map(|(after, before)| after - before),
        "relays": 0,
        "repair_requests": 0,
    }))
}

fn seed_referenced_transactions(
    pipeline: &Pipeline,
    source: &BenchmarkIngress,
    traffic: &DagTraffic,
) -> Result<()> {
    for payload in &traffic.setup {
        ensure!(
            matches!(
                source.submit(TRANSACTION, payload.clone()),
                BenchmarkAdmission::Queued
            ),
            "Could not queue the DAG fixture's referenced transactions"
        );
        pipeline.barrier(false)?;
    }
    let observed = pipeline.take_observations()?;
    let expected = traffic
        .blocks
        .iter()
        .flat_map(|block| block.transactions.iter().skip(ATTACHED))
        .map(|transaction| keccak256(transaction).0)
        .collect::<BTreeSet<_>>();
    let actual = observed
        .iter()
        .filter_map(|observation| match observation {
            NetworkObservation::Transaction(hash) => Some(*hash),
            NetworkObservation::Dag(_) => None,
        })
        .collect::<BTreeSet<_>>();
    ensure!(
        actual == expected && observed.len() == expected.len(),
        "DAG fixture references were not all admitted before timing"
    );
    Ok(())
}

fn verify_delivery(
    traffic: &DagTraffic,
    pipeline: &Pipeline,
    snapshot: &SinkSnapshot,
    original: &PeerRef,
    targets: &[&PeerRef],
    phase: &Phase,
) -> Result<Value> {
    ensure!(
        snapshot.total.failed == 0,
        "DAG fixture left sink write failures"
    );
    let packets = snapshot
        .packets
        .as_ref()
        .context("Missing exact DAG captures")?;
    let offered =
        phase.producers[0]
            .offered_at
            .iter()
            .fold(BTreeMap::new(), |mut first, &(id, at)| {
                first.entry(id).or_insert(at);
                first
            });
    let blocks = traffic
        .blocks
        .iter()
        .enumerate()
        .map(|(index, block)| (block.signed.hash, (index, block)))
        .collect::<BTreeMap<_, _>>();
    let mut receipts = BTreeSet::new();
    let mut latencies = Vec::new();
    let mut repair_requests = 0;
    let mut wire_bytes = Vec::new();
    for packet in packets {
        match packet.kind {
            DAG => {
                let rlp = rlp::Rlp::new(&packet.payload);
                let hash = keccak256(rlp.at(1)?.as_raw());
                let (index, block) = blocks.get(&hash).context("Unexpected DAG relay hash")?;
                let target = targets
                    .iter()
                    .position(|target| **target == packet.peer)
                    .context("DAG returned to its source or went to an unexpected peer")?;
                ensure!(
                    receipts.insert((target, hash)) && packet.payload == block.relay,
                    "DAG relay duplicated a write or changed canonical bytes"
                );
                let first = offered
                    .get(&(DAG.into(), *index))
                    .context("Missing DAG offer time")?;
                latencies.push(since(*first, packet.at));
                wire_bytes.push((target, *index, &packet.payload));
            }
            GET_DAG_SYNC => repair_requests += 1,
            PacketType::StatusPacket => (),
            kind => anyhow::bail!("Unexpected DAG fixture write {kind:?}"),
        }
    }
    ensure!(
        repair_requests == 0,
        "DAG fixture issued {repair_requests} repair requests"
    );
    ensure!(
        receipts.len() == traffic.blocks.len() * targets.len(),
        "Missing DAG relay at a destination"
    );
    let mut source_known = 0;
    let mut source_known_members = 0;
    for block in &traffic.blocks {
        for peer in std::iter::once(original).chain(targets.iter().copied()) {
            ensure!(
                pipeline.peer_knows_dag(peer, block.signed.hash.0)?,
                "DAG receipt did not update exact peer knowledge"
            );
            for transaction in &block.transactions {
                ensure!(
                    pipeline.peer_knows_transaction(peer, keccak256(transaction).0)?,
                    "DAG receipt did not update exact peer transaction knowledge"
                );
            }
        }
        source_known += 1;
        source_known_members += block.transactions.len();
    }
    wire_bytes.sort_unstable_by_key(|&(target, block, _)| (target, block));
    let mut canonical = Vec::new();
    for (_, _, bytes) in wire_bytes {
        canonical.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        canonical.extend_from_slice(bytes);
    }
    Ok(json!({
        "relays": receipts.len(),
        "repair_requests": repair_requests,
        "original_source_known_blocks": source_known,
        "original_source_known_transactions": source_known_members,
        "wire_keccak256": format!("{:#x}", keccak256(&canonical)),
        "first_offer_to_dag_accept": results::tails(&mut latencies),
    }))
}
