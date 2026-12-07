use std::{collections::BTreeMap, time::Instant};

use anyhow::{Context, Result, bail, ensure};
use rustaxa_execution::production_owner::socket_host::benchmark::{
    PipelineCheckpoint, SinkSnapshot,
};
use rustaxa_network::{
    packet::PacketType,
    peers::PeerRef,
    telemetry::{PacketOutcome, PacketSnapshot},
};
use rustaxa_types::keccak256;
use serde_json::{Value, json};

use crate::checks::{check_nonce_order, check_terminal_counts};

use super::{
    BATCH_SIZE, Case, DAG, DAG_SYNC, EMPTY_DAG_SYNC, GET_DAG_SYNC, InputId, Options, PACKET_KINDS,
    TRANSACTION, Traffic, VOTE,
    producers::Admission,
    results::{since, tails},
    transaction_packet,
};

pub(super) fn check_terminal_outcomes(
    before: &PipelineCheckpoint,
    after: &PipelineCheckpoint,
    counts: &[Admission; PACKET_KINDS],
    overload: bool,
) -> Result<Value> {
    use PacketOutcome::*;
    let mut rows = BTreeMap::new();
    let mut all_terminal = 0;
    for (id, admission) in counts.iter().enumerate() {
        let Ok(kind) = PacketType::try_from(id as u8) else {
            continue;
        };
        let counts: BTreeMap<_, _> = PacketOutcome::all()
            .iter()
            .filter_map(|&outcome| {
                let count = after.terminal_outcomes.terminal(kind, outcome)
                    - before.terminal_outcomes.terminal(kind, outcome);
                (count != 0).then_some((outcome.label(), count))
            })
            .collect();
        let terminal: u64 = counts.values().sum();
        all_terminal += terminal;
        if admission.offered == 0 && terminal == 0 {
            continue;
        }
        let actual = |outcome: PacketOutcome| counts.get(outcome.label()).copied().unwrap_or(0);
        let accepted = actual(DomainAccepted);
        let duplicate = actual(DomainDuplicate);
        let stale = actual(DispatchSession);
        let (expected_accepted, expected_duplicate) = match kind {
            VOTE | DAG => {
                let eligible = admission.queued.saturating_sub(stale);
                let first_accepted = before.terminal_outcomes.terminal(kind, DomainAccepted) == 0;
                let accepted = u64::from(eligible > 0 && first_accepted);
                (accepted, eligible - accepted)
            }
            _ => (admission.queued.saturating_sub(stale), 0),
        };
        let allowed = accepted + duplicate + if overload { stale } else { 0 };
        ensure!(
            terminal == allowed,
            "Unexpected {kind:?} terminal outcome: {counts:?}"
        );
        check_terminal_counts(
            id as u8,
            admission.queued,
            accepted,
            duplicate,
            terminal,
            expected_accepted,
            expected_duplicate,
        )?;
        rows.insert(id, counts);
    }
    ensure!(
        all_terminal == after.dispatched - before.dispatched,
        "Terminal outcomes differ from scheduler completions"
    );
    Ok(json!(rows))
}

pub(super) fn check_outcomes(
    snapshot: &PacketSnapshot,
    counts: &[Admission; PACKET_KINDS],
    options: &Options,
) -> Result<()> {
    ensure!(
        snapshot.queue_depth == [0; 3],
        "Collector reports a remaining queue"
    );
    for (kind, name) in [
        (TRANSACTION, "TransactionPacket"),
        (VOTE, "VotePacket"),
        (DAG, "DagBlockPacket"),
        (GET_DAG_SYNC, "GetDagSyncPacket"),
    ] {
        let expected = &counts[usize::from(u8::from(kind))];
        if expected.offered == 0 {
            continue;
        }
        let row = snapshot
            .rows
            .iter()
            .find(|row| row.version == 6 && row.kind == name)
            .context("Missing native collector row")?;
        ensure!(
            row.admitted == expected.queued
                && row.received <= expected.offered
                && expected.offered - row.received
                    <= expected
                        .rejected
                        .get("reader_session_rejected")
                        .copied()
                        .unwrap_or_default()
                && row.outbound == 0,
            "{name} collector counts differ from ingress"
        );
        let terminal: u64 = row
            .outcomes
            .iter()
            .filter(|entry| !expected.rejected.contains_key(entry.0))
            .map(|(_, count)| count)
            .sum();
        ensure!(
            terminal == expected.queued,
            "{name} terminal outcomes differ from queued inputs: {:?}",
            row.outcomes
        );
        let accepted = if kind == TRANSACTION {
            expected.queued
        } else {
            1
        };
        if !options.allow_overload {
            ensure!(
                row.outcomes.len() <= 2
                    && row.outcomes.get("domain_accepted") == Some(&accepted)
                    && row
                        .outcomes
                        .get("domain_duplicate")
                        .copied()
                        .unwrap_or_default()
                        == expected.queued - accepted,
                "{name} native outcomes differ from the fixture: {:?}",
                row.outcomes
            );
        }
    }
    Ok(())
}

pub(super) fn validate_outputs(
    snapshot: &SinkSnapshot,
    traffic: &Traffic,
    targets: &[PeerRef],
    sources: &[&PeerRef],
    options: &Options,
    gossip_passes: u64,
    dags_admitted: u64,
) -> Result<Value> {
    let count = |kind: PacketType| {
        snapshot
            .by_kind
            .get(&kind.into())
            .map_or(0, |counts| counts.accepted)
    };
    let (transactions, votes, dags) = (count(TRANSACTION), count(VOTE), count(DAG));
    let fanout = targets.len() as u64;
    let all_relay_targets = fanout + sources.len() as u64 - 1;
    if !options.allow_overload {
        ensure!(
            dags == dags_admitted * all_relay_targets,
            "DAG relay count differs from observed blocks and configured fan-out"
        );
    }
    if !options.allow_overload {
        ensure!(
            votes == all_relay_targets,
            "Vote relay count differs from configured fan-out"
        );
        ensure!(
            transactions >= fanout
                && transactions <= gossip_passes * (fanout + sources.len() as u64),
            "Unexpected number of transaction gossip writes"
        );
    }
    if !options.allow_overload {
        let canonical_transaction_size =
            transaction_packet(&traffic.transactions, &[]).len() as u64;
        for target in targets {
            let counts_for = |kind: PacketType| {
                snapshot
                    .by_destination_kind
                    .get(&((target.node, target.session.0), kind.into()))
                    .context("Missing packet kind for designated sink session")
            };
            let vote = counts_for(VOTE)?;
            let dag = counts_for(DAG)?;
            let tx = counts_for(TRANSACTION)?;
            ensure!(
                vote.accepted == 1
                    && vote.accepted_bytes == traffic.vote.packet.len() as u64
                    && dag.accepted == 1
                    && dag.accepted_bytes == traffic.dag.packet.len() as u64,
                "Designated sink vote and DAG totals differ from the canonical fixture"
            );
            ensure!(
                tx.accepted <= gossip_passes
                    && tx.transaction_members == traffic.transactions.len() as u64,
                "Designated sink transaction totals differ from the fixture"
            );
            if gossip_passes == 1 {
                ensure!(
                    tx.accepted == 1 && tx.accepted_bytes == canonical_transaction_size,
                    "Designated sink transaction packet size differs from the canonical fixture"
                );
            }
        }
    }
    let dag_syncs = count(DAG_SYNC);
    ensure!(
        dag_syncs == u64::from(options.case == Case::MixedPriorities),
        "Unexpected number of DAG sync responses"
    );
    ensure!(
        snapshot
            .by_kind
            .values()
            .map(|counts| counts.accepted)
            .sum::<u64>()
            == snapshot.total.accepted
            && snapshot
                .by_destination
                .values()
                .map(|counts| counts.accepted)
                .sum::<u64>()
                == snapshot.total.accepted
            && snapshot
                .by_kind
                .values()
                .map(|counts| counts.accepted_bytes)
                .sum::<u64>()
                == snapshot.total.accepted_bytes
            && snapshot
                .by_destination
                .values()
                .map(|counts| counts.accepted_bytes)
                .sum::<u64>()
                == snapshot.total.accepted_bytes,
        "Sink totals differ from the grouped counters"
    );
    let mut verified_transaction_sends = None;
    let mut verified_dag_member_sends = None;
    if let Some(packets) = &snapshot.packets {
        let peers = targets
            .iter()
            .chain(sources.iter().copied())
            .collect::<Vec<_>>();
        let mut delivered = vec![vec![false; traffic.transactions.len()]; peers.len()];
        let mut last_nonce = vec![BTreeMap::<usize, Option<u64>>::new(); peers.len()];
        let mut peer_votes = vec![0; peers.len()];
        let mut peer_dags = vec![0; peers.len()];
        for packet in packets {
            if packet.kind == PacketType::StatusPacket {
                continue;
            }
            if packet.kind == DAG_SYNC {
                ensure!(
                    packet.peer == *sources[0] && packet.payload == EMPTY_DAG_SYNC,
                    "DAG sync response changed canonical bytes or destination"
                );
                continue;
            }
            let index = peers
                .iter()
                .position(|peer| **peer == packet.peer)
                .context("Output went to an unexpected destination session")?;
            ensure!(
                sources.len() > 1 || index < targets.len(),
                "Output went back to its source session"
            );
            match packet.kind {
                VOTE => {
                    ensure!(
                        packet.payload == traffic.vote.packet,
                        "Vote relay changed canonical bytes"
                    );
                    let rlp = rlp::Rlp::new(&packet.payload);
                    ensure!(
                        rlp.at(0)?.as_raw() == traffic.vote.vote_rlp
                            && keccak256(rlp.at(0)?.as_raw()) == traffic.vote.hash,
                        "Vote relay changed the signed vote"
                    );
                    peer_votes[index] += 1;
                }
                DAG => {
                    ensure!(
                        packet.payload == traffic.dag.packet,
                        "DAG relay changed canonical bytes or member order"
                    );
                    peer_dags[index] += 1;
                }
                TRANSACTION => {
                    let envelope = rlp::Rlp::new(&packet.payload);
                    ensure!(
                        envelope.item_count()? == 2,
                        "Unexpected transaction gossip envelope"
                    );
                    let members = envelope.at(0)?;
                    let advertised_hashes = envelope.at(1)?.as_list::<ethereum_types::H256>()?;
                    ensure!(
                        members.item_count()? <= 500
                            && advertised_hashes.len() <= 5_000
                            && advertised_hashes
                                .iter()
                                .all(|hash| traffic.members.contains_key(hash)),
                        "Unexpected transaction gossip member count or advertised hash"
                    );
                    let mut packet_nonce = BTreeMap::new();
                    let previous_nonce = if sources.len() == 1 {
                        &mut last_nonce[index]
                    } else {
                        &mut packet_nonce
                    };
                    let mut canonical = Vec::with_capacity(members.item_count()?);
                    for member in members.iter() {
                        let entry = traffic.member(member.as_raw())?;
                        let offset = entry.batch * BATCH_SIZE + entry.nonce as usize % BATCH_SIZE;
                        let expected = &traffic.transactions[offset];
                        ensure!(
                            expected == member.as_raw()
                                && !std::mem::replace(&mut delivered[index][offset], true),
                            "Changed or duplicate transaction gossip member"
                        );
                        check_nonce_order(
                            previous_nonce.entry(entry.sender).or_default(),
                            entry.nonce,
                        )?;
                        canonical.push(expected.clone());
                    }
                    ensure!(
                        (!canonical.is_empty() || !advertised_hashes.is_empty())
                            && transaction_packet(&canonical, &advertised_hashes) == packet.payload,
                        "Transaction gossip changed canonical packet bytes"
                    );
                }
                kind => bail!("Unexpected captured packet type {kind:?}"),
            }
        }
        ensure!(
            peer_votes[..targets.len()].iter().all(|count| *count == 1)
                && peer_dags[..targets.len()].iter().all(|count| *count == 1)
                && peer_votes[targets.len()..].iter().all(|count| *count <= 1)
                && peer_dags[targets.len()..].iter().all(|count| *count <= 1),
            "Each sink must receive exactly one vote and one DAG block"
        );
        ensure!(
            delivered[..targets.len()]
                .iter()
                .flatten()
                .all(|delivered| *delivered),
            "Missing transaction gossip members"
        );
        verified_transaction_sends = Some(traffic.transactions.len() as u64 * fanout);
        verified_dag_member_sends = Some(traffic.dag_transactions.len() as u64 * fanout);
    } else if !options.allow_overload {
        verified_transaction_sends = Some(traffic.transactions.len() as u64 * fanout);
        verified_dag_member_sends = Some(traffic.dag_transactions.len() as u64 * fanout);
    }
    Ok(json!({
        "transaction_gossip_packets_all_sessions": transactions,
        "transaction_gossip_members_all_sessions": snapshot.total.transaction_members,
        "transaction_gossip_members": verified_transaction_sends,
        "transaction_bearing_dag_members": verified_dag_member_sends,
        "vote_packets_all_sessions": votes,
        "dag_block_packets_all_sessions": dags,
        "dag_sync_packets": dag_syncs,
    }))
}

pub(super) fn delivery_tails(
    snapshot: &SinkSnapshot,
    traffic: &Traffic,
    targets: &[PeerRef],
    first_offered: &BTreeMap<InputId, Instant>,
) -> Result<Value> {
    let Some(packets) = snapshot.packets.as_ref() else {
        return Ok(Value::Null);
    };
    let mut transaction = Vec::new();
    let mut vote = Vec::new();
    let mut dag = Vec::new();
    let first = |kind: PacketType, batch| {
        first_offered
            .get(&(kind.into(), batch))
            .copied()
            .context("No source offer timestamp")
    };
    for packet in packets
        .iter()
        .filter(|packet| targets.contains(&packet.peer))
    {
        match packet.kind {
            TRANSACTION => {
                for member in rlp::Rlp::new(&packet.payload).at(0)?.iter() {
                    let member = traffic.member(member.as_raw())?;
                    transaction.push(since(first(TRANSACTION, member.batch)?, packet.at));
                }
            }
            VOTE => vote.push(since(first(VOTE, 0)?, packet.at)),
            DAG => dag.push(since(first(DAG, 0)?, packet.at)),
            _ => (),
        }
    }
    Ok(json!({
        "first_offer_to_transaction_member_accept": tails(&mut transaction),
        "first_offer_to_vote_accept": tails(&mut vote),
        "first_offer_to_dag_accept": tails(&mut dag),
    }))
}

#[cfg(test)]
mod tests {
    #[test]
    fn rejects_two_individually_sorted_writes_in_reverse_nonce_order() -> anyhow::Result<()> {
        use rustaxa_execution::production_owner::socket_host::benchmark::BenchmarkSink;
        use rustaxa_network::peers::SessionId;

        use crate::{fixtures::Fixture, workload::node};

        use super::*;

        let storage = tempfile::tempdir()?;
        let options = Options::parse(
            "--case smoke --groups 1"
                .split_whitespace()
                .map(str::to_owned),
        )?
        .context("smoke options")?;
        let traffic = Traffic::prepare(&Fixture::new(storage.path())?, &options)?;
        let source = PeerRef::new(node(1), SessionId(1));
        let target = PeerRef::new(node(2), SessionId(2));
        let sink = BenchmarkSink::new(true);
        let packets = [
            transaction_packet(&traffic.transactions[..4], &[]),
            transaction_packet(&traffic.transactions[4..], &[]),
        ];
        let validate = |first: usize, second: usize| -> Result<Value> {
            sink.reset();
            let mut write = sink.writer();
            write(&target, VOTE, &traffic.vote.packet)?;
            write(&target, DAG, &traffic.dag.packet)?;
            write(&target, TRANSACTION, &packets[first])?;
            write(&target, TRANSACTION, &packets[second])?;
            validate_outputs(
                &sink.seal(),
                &traffic,
                std::slice::from_ref(&target),
                &[&source],
                &options,
                2,
                1,
            )
        };
        validate(0, 1)?;
        let error = validate(1, 0).unwrap_err();
        assert!(error.to_string().contains("out of nonce order"));
        Ok(())
    }
}
