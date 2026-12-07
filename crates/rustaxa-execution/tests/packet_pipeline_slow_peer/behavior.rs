//! Checks ordered writes and retirement on authenticated connections.

use rustaxa_consensus::{ConsensusEffectId, ConsensusTransportPort, GossipVoteRequest};

use super::*;

#[test]
fn required_send_follows_the_pending_sync_response() -> Result<()> {
    let (_root, host, status, expected_sync) = setup()?;
    let mut peer = Endpoint::connect(&host, 2, TarcapVersion::V5, &status)?;
    wait_for_peers(&host, 1)?;
    let trace = host.trace_benchmark_writes()?;
    let vote = Fixture::validator_vote(0, 1)?;
    peer.request_sync()?;
    peer.sync_read_start()?;
    thread::scope(|scope| -> Result<()> {
        let send = scope.spawn(|| {
            host.gossip_vote(&GossipVoteRequest {
                effect_id: ConsensusEffectId {
                    generation: 1,
                    sequence: 10_000,
                },
                vote_rlp: vote.vote_rlp.clone(),
                proposed_block_rlp: Vec::new(),
                rebroadcast: false,
            })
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
            && samples[0].acknowledged <= samples[1].write.start.started,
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
    let (_root, host, status, expected_sync) = setup()?;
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
fn shutdown_interrupts_pending_sync_and_acknowledges_failure() -> Result<()> {
    let (_root, host, status, _) = setup()?;
    let mut peer = Endpoint::connect(&host, 2, TarcapVersion::V5, &status)?;
    wait_for_peers(&host, 1)?;
    let trace = host.trace_benchmark_writes()?;
    peer.request_sync()?;
    let pending = peer.sync_read_start()?;
    host.stop_and_join();
    let samples = trace.take();
    ensure!(
        samples.len() == 1,
        "Expected one final native send acknowledgment"
    );
    let sample = &samples[0];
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

fn setup() -> Result<(tempfile::TempDir, ProductionNetworkHost, Vec<u8>, Vec<u8>)> {
    let root = tempfile::tempdir()?;
    let fixture = Fixture::with_votes(&root.path().join("inputs"), 0, 0, 1)?;
    let app = fixture.open(&root.path().join("owner"))?;
    let period = sync_period(&fixture)?;
    app.stage_benchmark_sync_data(&period)?;
    let mut payload = RlpStream::new_list(3);
    payload.append(&true).append_raw(&period, 1).append(&0u8);
    let (host, _, status) = start_host(&app, 2)?;
    Ok((root, host, status, payload.out().to_vec()))
}

fn wait_for_samples(trace: &WriteTrace, expected: usize) -> Result<Vec<WriteSample>> {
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
