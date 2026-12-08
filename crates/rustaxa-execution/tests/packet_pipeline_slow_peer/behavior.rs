//! Checks ordered writes and retirement on authenticated connections.

use rustaxa_consensus::{ConsensusEffectId, GossipVoteRequest};
use rustaxa_network::transport::SessionConfig;
use rustaxa_types::validator_signals::network::{DEFERRED_USAGE, DEFERRED_WRITES, WriterOutcome};

use rustaxa_execution::{
    ProductionApplication, production_owner::socket_host::slow_peer_benchmark::DeferredUsage,
};

use super::*;

#[test]
fn required_send_follows_the_pending_sync_response() -> Result<()> {
    let BehaviorFixture {
        root: _root,
        app,
        host,
        status,
        expected_sync,
        ..
    } = setup()?;
    let mut peer = Endpoint::connect(&host, 2, TarcapVersion::V5, &status)?;
    wait_for_peers(&host, 1)?;
    let trace = host.trace_benchmark_writes()?;
    let vote = Fixture::validator_vote(0, 1)?;
    peer.request_sync()?;
    peer.sync_read_start()?;
    thread::scope(|scope| -> Result<()> {
        let send = scope.spawn(|| {
            app.send_benchmark_vote(
                &host,
                &GossipVoteRequest {
                    effect_id: ConsensusEffectId {
                        generation: 1,
                        sequence: 10_000,
                    },
                    vote_rlp: vote.vote_rlp.clone(),
                    proposed_block_rlp: Vec::new(),
                    rebroadcast: false,
                },
            )
        });
        let received_sync = peer.receive(PacketType::PbftSyncPacket);
        let received_vote = peer.receive(PacketType::VotePacket);
        let report = send.join().expect("Vote transport thread")?;
        ensure!(
            report.succeeded,
            "Required vote failed: {}",
            report.error_code
        );
        ensure!(
            received_sync?.1.as_ref() == expected_sync,
            "Wrong sync bytes"
        );
        ensure!(received_vote?.1.as_ref() == vote.packet, "Wrong vote bytes");
        Ok(())
    })?;
    let samples = wait_for_samples(&trace, 2)?;
    ensure!(
        samples[0].write.start.packet == PacketType::PbftSyncPacket
            && samples[1].write.start.packet == PacketType::VotePacket
            && samples[0].acknowledged <= samples[1].write.completed,
        "Required write overtook the sync acknowledgment"
    );
    ensure!(
        host.benchmark_packet_reservations()? == (0, 0),
        "Ingress reservations remain"
    );
    Ok(())
}

#[test]
fn same_session_sync_waits_while_another_peer_in_its_lane_gets_a_response() -> Result<()> {
    let BehaviorFixture {
        root: _root,
        app: _app,
        host,
        status,
        expected_sync,
        ..
    } = setup()?;
    let mut slow = Endpoint::connect(&host, 2, TarcapVersion::V5, &status)?;
    let mut other = Endpoint::connect(&host, 3, TarcapVersion::V5, &status)?;
    wait_for_peers(&host, 2)?;
    let trace = host.trace_benchmark_writes()?;
    slow.request_sync()?;
    slow.sync_read_start()?;
    slow.request_sync()?;
    other.request_sync()?;
    let (other_receipt, bytes) = other.receive(PacketType::PbftSyncPacket)?;
    ensure!(
        bytes.as_ref() == expected_sync,
        "Wrong sync bytes for independent peer"
    );
    for _ in 0..2 {
        let (_, bytes) = slow.receive(PacketType::PbftSyncPacket)?;
        ensure!(bytes.as_ref() == expected_sync, "Wrong ordered sync bytes");
    }
    let samples = wait_for_samples(&trace, 3)?;
    let slow_writes = samples
        .iter()
        .filter(|sample| sample.write.start.target == slow.id)
        .collect::<Vec<_>>();
    ensure!(
        slow_writes.len() == 2
            && slow_writes[0].write.completed >= other_receipt
            && slow_writes[0].acknowledged <= slow_writes[1].write.start.started,
        "One peer's queued sync response prevented another peer's progress"
    );
    ensure!(
        host.benchmark_packet_reservations()? == (0, 0),
        "Ingress reservations remain"
    );
    Ok(())
}

#[test]
fn healthy_relay_in_the_same_lane_completes_while_the_sync_peer_cannot_read() -> Result<()> {
    let BehaviorFixture {
        root: _root,
        app,
        host,
        status,
        expected_sync,
        ..
    } = setup()?;
    let (mut slow, mut source, mut healthy) = relay_peers(&host, &status)?;
    let trace = host.trace_benchmark_writes()?;
    slow.request_sync()?;
    let pending = slow.sync_read_start()?;

    let votes = (1..=3)
        .map(|round| Fixture::validator_vote(0, round))
        .collect::<Result<Vec<_>>>()?;
    let mut last_healthy_receipt = pending;
    for vote in &votes {
        source.send_vote(vote)?;
        let (receipt, bytes) = healthy.receive(PacketType::VotePacket)?;
        ensure!(
            bytes.as_ref() == vote.packet,
            "Wrong healthy vote bytes or order"
        );
        last_healthy_receipt = receipt;
    }
    let (_, bytes) = slow.receive(PacketType::PbftSyncPacket)?;
    ensure!(bytes.as_ref() == expected_sync, "Wrong sync bytes");
    for vote in &votes {
        let (_, bytes) = slow.receive(PacketType::VotePacket)?;
        ensure!(
            bytes.as_ref() == vote.packet,
            "Wrong retained vote bytes or order"
        );
    }

    let samples = wait_for_samples(&trace, 1 + votes.len() * 2)?;
    let sync = samples
        .iter()
        .find(|sample| sample.write.start.packet == PacketType::PbftSyncPacket)
        .context("Missing sync write")?;
    ensure!(
        last_healthy_receipt < sync.write.completed,
        "Healthy votes waited for the sync writer"
    );
    for (target, healthy) in [(healthy.id, true), (slow.id, false)] {
        let relays = samples
            .iter()
            .filter(|sample| {
                sample.write.start.packet == PacketType::VotePacket
                    && sample.write.start.target == target
            })
            .collect::<Vec<_>>();
        ensure!(
            relays.len() == votes.len(),
            "Wrong number of vote acknowledgments"
        );
        for (sample, vote) in relays.into_iter().zip(&votes) {
            ensure!(
                sample.write.succeeded
                    && sample.write.start.object_hash == vote.hash.0
                    && sample.write.completed <= sample.acknowledged
                    && if healthy {
                        sample.acknowledged < sync.write.completed
                    } else {
                        sample.write.start.started >= sync.acknowledged
                    },
                "Vote write or acknowledgment was out of order"
            );
        }
    }
    host.stop_and_join();
    ensure!(
        trace.shutdown_usage() == Some(DeferredUsage::default()),
        "Deferred reservations remain"
    );
    ensure!(
        app.benchmark_effect_counts()? == (0, 0),
        "Native effects remain"
    );
    Ok(())
}

#[test]
fn replacement_session_does_not_receive_retired_sync_work() -> Result<()> {
    let BehaviorFixture {
        root: _root,
        app,
        host,
        status,
        expected_sync,
        collector,
    } = setup()?;
    let mut old = Endpoint::connect(&host, 2, TarcapVersion::V5, &status)?;
    wait_for_peers(&host, 1)?;
    let old_session = host
        .benchmark_session_id(old.id)?
        .context("Missing old session")?;
    let trace = host.trace_benchmark_writes()?;
    old.request_sync()?;
    let pending = old.sync_read_start()?;
    old.request_sync()?;
    let deadline = Instant::now() + WAIT;
    while host.queued_packets()? == 0 {
        ensure!(
            Instant::now() < deadline,
            "Old session sync request was never queued"
        );
        thread::sleep(Duration::from_micros(100));
    }
    drop(old);
    wait_for_peers(&host, 0)?;
    // The collector samples the first sync request in each capability version.
    let mut replacement = Endpoint::connect(&host, 2, TarcapVersion::V6, &status)?;
    wait_for_peers(&host, 1)?;
    let new_session = host
        .benchmark_session_id(replacement.id)?
        .context("Missing replacement session")?;
    ensure!(
        new_session != old_session,
        "Replacement reused the old session ID"
    );
    let replacement_offer = Instant::now();
    replacement.request_sync()?;
    let (receipt, bytes) = replacement.receive(PacketType::PbftSyncPacket)?;
    ensure!(
        bytes.as_ref() == expected_sync,
        "Wrong replacement sync bytes"
    );

    let samples = wait_for_samples(&trace, 2)?;
    let [old, replacement_write] = samples.as_slice() else {
        anyhow::bail!("Expected one retired write and one replacement write");
    };
    let snapshot = collector.snapshot();
    for (version, session, sample) in [(5, old_session, old), (6, new_session, replacement_write)] {
        let request = snapshot
            .traces
            .iter()
            .find(|trace| {
                trace.source.peer.node == replacement.id
                    && trace.source.peer.session.0 == session
                    && trace.source.capability_version == version
                    && trace.source.packet_type == PacketType::GetPbftSyncPacket
            })
            .context("Missing sync request capture")?;
        ensure!(
            request.outcome == "domain_accepted"
                && request.source.packet_id == sample.write.start.source_id,
            "Sync acknowledgment used a request from another session"
        );
    }
    ensure!(
        old.write.start.target == replacement.id
            && old.write.start.started <= pending
            && pending <= old.write.completed
            && old.write.completed <= old.acknowledged
            && old.acknowledged <= replacement_offer
            && !old.write.succeeded
            && old.write.deferred
            && replacement_write.write.start.target == replacement.id,
        "Old sync work escaped its authenticated session"
    );
    let timing = Timings {
        offer: replacement_offer,
        receipt,
        sample: samples
            .into_iter()
            .nth(1)
            .context("Missing replacement write")?,
    };
    timing.verify()?;
    ensure!(
        host.benchmark_packet_reservations()? == (0, 0),
        "Ingress reservations remain"
    );
    host.stop_and_join();
    ensure!(
        trace.take().is_empty(),
        "Retired work produced an extra write"
    );
    ensure!(
        trace.shutdown_usage() == Some(DeferredUsage::default()),
        "Deferred reservations remain"
    );
    ensure!(
        app.benchmark_effect_counts()? == (0, 0),
        "Native effects remain"
    );
    Ok(())
}

#[test]
fn shutdown_interrupts_pending_sync_and_acknowledges_failure() -> Result<()> {
    let BehaviorFixture {
        root: _root,
        app,
        host,
        status,
        ..
    } = setup()?;
    let (mut slow, mut source, mut healthy) = relay_peers(&host, &status)?;
    let trace = host.trace_benchmark_writes()?;
    let cancelled = DEFERRED_WRITES.get(WriterOutcome::Cancelled as usize);
    slow.request_sync()?;
    let pending = slow.sync_read_start()?;
    let vote = Fixture::validator_vote(0, 1)?;
    source.send_vote(&vote)?;
    ensure!(
        healthy.receive(PacketType::VotePacket)?.1.as_ref() == vote.packet,
        "Wrong healthy vote"
    );
    ensure!(
        app.benchmark_effect_counts()?.1 >= 2,
        "No retained sync and vote effects"
    );
    host.stop_and_join();
    ensure!(
        DEFERRED_WRITES.get(WriterOutcome::Cancelled as usize) > cancelled,
        "The interrupted active sync write did not record cancellation"
    );
    ensure!(
        trace.shutdown_usage() == Some(DeferredUsage::default()),
        "Deferred reservations remain"
    );
    ensure!(
        app.benchmark_effect_counts()? == (0, 0),
        "Native effects remain"
    );
    let samples = trace.take();
    ensure!(
        samples.len() == 2,
        "Wrong native write acknowledgment count"
    );
    let sample = samples
        .iter()
        .find(|sample| sample.write.start.packet == PacketType::PbftSyncPacket)
        .context("Missing failed sync write")?;
    ensure!(
        sample.write.start.started <= pending
            && pending <= sample.write.completed
            && sample.write.completed <= sample.acknowledged
            && !sample.write.succeeded
            && !host.is_running(),
        "Pending socket write did not retire on shutdown"
    );
    Ok(())
}

#[test]
#[ignore = "Waits for the production socket write deadline."]
fn sync_write_timeout_acknowledges_failure_and_releases_usage() -> Result<()> {
    let BehaviorFixture {
        root: _root,
        app,
        host,
        status,
        ..
    } = setup()?;
    let mut peer = Endpoint::connect(&host, 2, TarcapVersion::V5, &status)?;
    wait_for_peers(&host, 1)?;
    let trace = host.trace_benchmark_writes()?;
    let failed = DEFERRED_WRITES.get(WriterOutcome::Failed as usize);
    let stopped = DEFERRED_WRITES.get(WriterOutcome::SlowEnded as usize);
    peer.request_sync()?;
    let pending = peer.sync_read_start()?;
    ensure!(
        host.benchmark_pending_socket_writes()?.0 == 1,
        "The sync writer has no reserved job"
    );

    let timeout = SessionConfig::default().packet_timeout;
    let deadline = pending + timeout + Duration::from_secs(5);
    let sample = loop {
        let mut samples = trace.take();
        if let Some(sample) = samples.pop() {
            ensure!(samples.is_empty(), "Unexpected sync completion count");
            break sample;
        }
        ensure!(Instant::now() < deadline, "Missing sync write timeout");
        thread::sleep(Duration::from_millis(10));
    };
    ensure!(
        sample.write.start.packet == PacketType::PbftSyncPacket
            && sample.write.deferred
            && !sample.write.succeeded
            && sample.write.start.started <= pending
            && sample.write.completed - sample.write.start.started
                >= timeout.saturating_sub(Duration::from_millis(20))
            && sample.write.completed <= sample.acknowledged,
        "The unread response did not fail at the socket deadline"
    );
    ensure!(
        DEFERRED_WRITES.get(WriterOutcome::Failed as usize) == failed + 1
            && DEFERRED_WRITES.get(WriterOutcome::SlowEnded as usize) == stopped + 1
            && DEFERRED_USAGE.get(0) == Some(0)
            && DEFERRED_USAGE.get(1) == Some(0)
            && host.benchmark_pending_socket_writes()? == (0, 0),
        "Timeout signals do not reconcile with socket job release"
    );
    host.stop_and_join();
    ensure!(
        trace.shutdown_usage() == Some(DeferredUsage::default())
            && app.benchmark_effect_counts()? == (0, 0),
        "Timed-out effects or reservations remain after shutdown"
    );
    Ok(())
}

fn relay_peers(
    host: &ProductionNetworkHost,
    status: &[u8],
) -> Result<(Endpoint, Endpoint, Endpoint)> {
    let mut keys = [2, 3, 4]
        .map(|key| Ok((node_id(key)?, key)))
        .into_iter()
        .collect::<Result<Vec<_>>>()?;
    keys.sort_unstable();
    let connect = |index: usize| {
        Endpoint::connect_with_receive_limit(
            host,
            keys[index].1,
            TarcapVersion::V6,
            status,
            index == 0,
        )
    };
    let peers = (connect(0)?, connect(1)?, connect(2)?);
    wait_for_peers(host, 3)?;
    Ok(peers)
}

struct BehaviorFixture {
    host: ProductionNetworkHost,
    app: ProductionApplication,
    root: tempfile::TempDir,
    status: Vec<u8>,
    expected_sync: Vec<u8>,
    collector: Arc<PacketCollector>,
}

fn setup() -> Result<BehaviorFixture> {
    let root = tempfile::tempdir()?;
    let fixture = Fixture::with_votes(&root.path().join("inputs"), 0, 0, 1)?;
    let app = fixture.open(&root.path().join("owner"))?;
    let period = sync_period(&fixture)?;
    app.stage_benchmark_sync_data(&period)?;
    let mut payload = RlpStream::new_list(3);
    payload.append(&true).append_raw(&period, 1).append(&0u8);
    let (host, collector, status) = start_host(&app, 4)?;
    Ok(BehaviorFixture {
        host,
        app,
        root,
        status,
        expected_sync: payload.out().to_vec(),
        collector,
    })
}

pub(super) fn wait_for_samples(trace: &WriteTrace, expected: usize) -> Result<Vec<WriteSample>> {
    let deadline = Instant::now() + WAIT;
    let mut samples = Vec::new();
    loop {
        samples.extend(trace.take());
        if samples.len() >= expected {
            ensure!(samples.len() == expected, "Unexpected trace count");
            return Ok(samples);
        }
        ensure!(
            Instant::now() < deadline,
            "Native write acknowledgment timed out"
        );
        thread::sleep(Duration::from_micros(100));
    }
}
