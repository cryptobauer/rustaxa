//! Replays distinct and repeated signed votes through native admission.

use std::path::Path;

use bytes::Bytes;
use rlp::Rlp;

use super::*;

pub(super) fn run(mut row: Value, options: &Options, root: &Path) -> Result<Value> {
    let fixture = Fixture::with_votes(root, 0, 0, options.groups)?;
    let application = fixture.open(&root.join("vote-node"))?;
    let sink = BenchmarkSink::new(true);
    let collector = options
        .collector
        .then(|| Arc::new(PacketCollector::default()));
    let pipeline = Pipeline::start(
        &application,
        sink.clone(),
        collector.clone(),
        options.gossip_interval,
    )?;
    let source = pipeline.add_peer(NodeId::new([1; 64]))?;
    let targets = (0..options.sinks)
        .map(|index| pipeline.add_peer(NodeId::new([index as u8 + 2; 64])))
        .collect::<Result<Vec<_>>>()?;
    let evicted = options.case == Case::VoteEvicted;
    let rounds = if evicted { 3 } else { 1 };
    let unique = rounds * options.groups;
    let mut expected = Vec::with_capacity(unique);
    let mut inputs = Vec::with_capacity(unique * options.copies);
    let mut first_round = Vec::new();
    for round in 1..=rounds {
        for validator in 0..options.groups {
            let group = expected.len();
            let vote = Fixture::validator_vote(validator, round as u64)?;
            expected.push(vote.vote_rlp);
            for _ in 0..options.copies {
                inputs.push(Input {
                    kind: VOTE,
                    batch: group,
                    payload: Bytes::copy_from_slice(&vote.packet),
                });
            }
            if evicted && round == 1 {
                first_round.push(Input {
                    kind: VOTE,
                    batch: group,
                    payload: Bytes::from(vote.packet),
                });
            }
        }
    }
    inputs.extend(first_round);
    let mut signed = Vec::new();
    for vote in &inputs {
        signed.extend_from_slice(&(vote.payload.len() as u64).to_le_bytes());
        signed.extend_from_slice(&vote.payload);
    }
    let count = inputs.len() as u64;
    let baseline = pipeline.barrier(false)?;
    sink.reset();
    let mut phase = offer(
        &pipeline,
        std::slice::from_ref(&source),
        inputs,
        options,
        &AtomicU64::new(baseline.dispatched),
    )?;
    let end = pipeline.barrier(false)?;
    let snapshot = sink.snapshot();
    ensure!(
        end.dispatched - baseline.dispatched == count
            && end.dispatch_errors == baseline.dispatch_errors
            && end.outstanding_bytes == 0
            && end.outstanding_slots == 0
            && end.queued == 0
            && snapshot.total.failed == 0,
        "Vote workload did not dispatch and drain every input"
    );
    let terminal = vote_terminals(&baseline, &end, phase.aggregate(), unique as u64)?;
    let mut first_offer = vec![None; unique];
    for &((_, group), instant) in &phase.producers[0].offered_at {
        first_offer[group].get_or_insert(instant);
    }
    let mut latencies = Vec::with_capacity(expected.len() * targets.len());
    let mut receipts = vec![Vec::new(); targets.len()];
    for packet in snapshot.packets.context("Missing exact vote capture")? {
        if packet.kind == PacketType::StatusPacket {
            continue;
        }
        ensure!(packet.kind == VOTE, "Unexpected vote fixture output");
        let target = targets
            .iter()
            .position(|peer| *peer.peer() == packet.peer)
            .context("Vote relay went to an unexpected session")?;
        let envelope = Rlp::new(&packet.payload);
        ensure!(
            envelope.item_count()? == 2 && envelope.val_at::<u8>(1)? == 0,
            "Unexpected vote relay sidecar"
        );
        let group = receipts[target].len();
        let offered = first_offer
            .get(group)
            .copied()
            .flatten()
            .context("Missing vote offer")?;
        latencies.push(since(offered, packet.at));
        receipts[target].push(envelope.at(0)?.as_raw().to_vec());
    }
    ensure!(
        receipts.iter().all(|packets| *packets == expected),
        "Missing or reordered canonical vote relay"
    );
    let elapsed = since(phase.start, end.at);
    let scheduler = end
        .scheduler_cpu_ns
        .zip(baseline.scheduler_cpu_ns)
        .map(|(a, b)| a - b);
    let processing = scheduler
        .zip(phase.cpu_ns())
        .map(|(cpu, producer)| cpu + producer);
    results::add_cost_reports(&mut row, &pipeline)?;
    row["fixture_keccak256"] = json!(format!("{:#x}", keccak256(&signed)));
    row["offered_load_window"] = phase.report();
    row["completion"] = json!({
        "admission_elapsed_ns": elapsed,
        "dispatched_packets": count,
        "terminal_outcomes_by_wire_kind": terminal,
        "scheduler_cpu_ns_per_dispatched_packet": per_item(scheduler, count),
        "scheduler_thread_admission_cpu_ns": scheduler,
        "processing_thread_cpu_ns": processing,
        "queued_packets": end.queued,
        "outstanding_packet_slots": end.outstanding_slots,
        "outstanding_payload_bytes": end.outstanding_bytes,
    });
    row["useful_work"] = json!({
        "new_votes": unique,
        "duplicate_votes": count - unique as u64,
        "acknowledged_vote_receipts": unique * targets.len(),
        "new_votes_per_second": rate(unique as u64, elapsed),
        "first_offer_to_vote_accept": results::tails(&mut latencies),
        "processing_cpu_ns_per_new_vote": per_item(processing, unique as u64),
        "finalized_transfers": 0,
    });
    if options.case == Case::VoteRepeated {
        row["useful_work"]["second_source_duplicates"] =
            json!(check_second_source(&pipeline, &sink, options, &end)?);
    }
    if let Some(collector) = collector {
        row["packet_collector"] = results::collector(collector.snapshot());
    }
    pipeline.stop();
    Ok(row)
}

fn check_second_source(
    pipeline: &Pipeline,
    sink: &BenchmarkSink,
    options: &Options,
    previous: &PipelineCheckpoint,
) -> Result<u64> {
    let relay_count = || {
        sink.snapshot()
            .by_kind
            .get(&u8::from(VOTE))
            .map_or(0, |count| count.accepted)
    };
    let relay_count_before = relay_count();
    let other = pipeline.add_peer(NodeId::new([0x20; 64]))?;
    let before = pipeline.barrier(false)?;
    ensure!(
        before.dispatched == previous.dispatched + 1,
        "Second source setup did not dispatch exactly one Status"
    );
    let inputs = (options.groups.saturating_sub(8)..options.groups)
        .map(|batch| {
            Ok(Input {
                kind: VOTE,
                batch,
                payload: Bytes::from(Fixture::validator_vote(batch, 1)?.packet),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let count = inputs.len() as u64;
    let offered = offer(
        pipeline,
        &[other],
        inputs,
        options,
        &AtomicU64::new(before.dispatched),
    )?;
    let end = pipeline.barrier(false)?;
    vote_terminals(&before, &end, offered.aggregate(), 0)?;
    ensure!(
        end.dispatched - before.dispatched == count
            && relay_count() == relay_count_before
            && end.outstanding_bytes == 0
            && end.outstanding_slots == 0,
        "Second source replay changed vote decisions, relays or reservations"
    );
    Ok(count)
}

fn vote_terminals(
    before: &PipelineCheckpoint,
    after: &PipelineCheckpoint,
    ingress: Admission,
    accepted: u64,
) -> Result<Value> {
    let outcomes = PacketOutcome::all()
        .iter()
        .filter_map(|&outcome| {
            let count = after.terminal_outcomes.terminal(VOTE, outcome)
                - before.terminal_outcomes.terminal(VOTE, outcome);
            (count != 0).then_some((outcome.label(), count))
        })
        .collect::<BTreeMap<_, _>>();
    let duplicates = ingress.queued.saturating_sub(accepted);
    ensure!(
        ingress.offered == ingress.queued
            && ingress.queued == after.dispatched - before.dispatched
            && outcomes.values().sum::<u64>() == ingress.queued
            && outcomes
                .get(PacketOutcome::DomainAccepted.label())
                .copied()
                .unwrap_or(0)
                == accepted
            && outcomes
                .get(PacketOutcome::DomainDuplicate.label())
                .copied()
                .unwrap_or(0)
                == duplicates,
        "Vote terminal outcomes differ from the fixture: {outcomes:?}"
    );
    Ok(json!(BTreeMap::from([(u8::from(VOTE), outcomes)])))
}
