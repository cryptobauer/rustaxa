//! Checks transaction decoding, known admissions and gossip dependencies.

use super::*;

#[test]
fn transaction_packet_decoder_preserves_members_and_rejects_bad_shape() {
    let mut packet = RlpStream::new_list(2);
    packet.begin_list(1);
    packet.append_raw(&[0x01], 1);
    packet.begin_list(1);
    packet.append(&H256::from([7; 32]));
    let (transactions, hashes) = decode_transaction_packet(&packet.out()).unwrap();
    assert_eq!(transactions, vec![vec![0x01]]);
    assert_eq!(hashes, vec![[7; 32]]);
    assert!(matches!(
        decode_transaction_packet(&[0xc0]),
        Err(TransactionPacketDecodeError::Malformed)
    ));
}

#[test]
fn known_transaction_packet_member_is_benign_without_regossip() {
    let report = TransactionPacketIngressReport {
        submission: crate::PublicTransactionSubmissionReport {
            transaction_hash: H256::from([9; 32]),
            accepted: false,
            message: "Transaction already in transactions pool".to_owned(),
            verification_status:
                crate::transaction_manager::TransactionManagerVerifyTransactionStatus::Accepted,
            queue_status: Some(TransactionQueueInsertStatus::Known),
            transaction_observed: false,
        },
        peer_id: peer(3),
        observe_transaction: false,
        transaction_rlp: vec![0x01],
    };

    assert!(transaction_packet_member_is_benign(&report));
    assert!(!report.observe_transaction);
}

#[test]
fn transaction_gossip_known_marks_depend_on_successful_send() {
    let mut api = ConsensusNetworkApi::new();
    let decision = api.enqueue_transaction_gossip(
        6,
        77,
        vec![(peer(4), Vec::new())],
        vec![TransactionGossipAccount {
            sender: [3; 20].into(),
            transactions: vec![crate::TransactionGossipEntry {
                hash: H256::from([5; 32]),
                transaction_rlp: vec![0x01],
            }],
        }],
        &[0],
    );
    assert_eq!(decision.queued_effect_count, 2);
    let send = api.drain_work(6, 10).effects;
    assert_eq!(send.len(), 1);
    assert_eq!(send[0].kind, NETWORK_EFFECT_KIND_SEND_PACKET);
    let failed = effect_result(&send[0], NETWORK_EFFECT_RESULT_STATUS_FAILED);
    assert_eq!(api.report_effect_results(vec![failed]).status, 0);
    assert!(api.drain_work(6, 10).effects.is_empty());
}

#[test]
fn transaction_gossip_preserves_unknown_member_order_for_each_peer() {
    let mut api = ConsensusNetworkApi::new();
    let decision = api.enqueue_transaction_gossip(
        6,
        77,
        vec![(peer(4), vec![2]), (peer(5), vec![1])],
        vec![TransactionGossipAccount {
            sender: [3; 20].into(),
            transactions: (1..=3)
                .map(|id| crate::TransactionGossipEntry {
                    hash: H256::from([id; 32]),
                    transaction_rlp: vec![id],
                })
                .collect(),
        }],
        &[0, 1, 2],
    );
    assert_eq!(decision.queued_effect_count, 6);
    let sends = api.drain_work(6, 10).effects;
    assert_eq!(sends.len(), 2);
    for (send, (recipient, first)) in sends.iter().zip([(4, 1), (5, 2)]) {
        assert_eq!(send.peer_id, peer(recipient));
        assert_eq!(send.payload_bytes, [0xc4, 0xc2, first, 3, 0xc0]);
    }
    let results = vec![
        effect_result(&sends[0], NETWORK_EFFECT_RESULT_STATUS_OK),
        effect_result(&sends[1], NETWORK_EFFECT_RESULT_STATUS_FAILED),
    ];
    assert_eq!(api.report_effect_results(results).status, 0);
    let marks = api.drain_work(6, 10).effects;
    assert_eq!(marks.len(), 2);
    for (mark, id) in marks.iter().zip([1, 3]) {
        assert_eq!(mark.kind, NETWORK_EFFECT_KIND_MARK_PEER_KNOWN);
        assert_eq!(mark.peer_id, peer(4));
        assert_eq!(mark.object_hash, [id; 32]);
    }
}

#[test]
fn transaction_gossip_validates_ids_and_uses_the_last_probe_for_a_repeated_hash() {
    let mut api = ConsensusNetworkApi::new();
    let prepare = |api: &mut ConsensusNetworkApi| {
        api.prepare_egress(
            NetworkEgressPrepareRequest {
                family: NETWORK_EGRESS_FAMILY_TRANSACTION_GOSSIP,
                transport_lane: 6,
                source_payload_id: 99,
                source_peer_id: peer(0),
                rebroadcast: false,
                object_hash: [0; 32],
                payload_bytes: Vec::new(),
                related_payload_bytes: Vec::new(),
            },
            vec![TransactionGossipAccount {
                sender: [3; 20].into(),
                transactions: [1, 2, 1]
                    .into_iter()
                    .map(|id| crate::TransactionGossipEntry {
                        hash: H256::from([id; 32]),
                        transaction_rlp: vec![id],
                    })
                    .collect(),
            }],
            Vec::new(),
            77,
        )
        .unwrap()
        .token
    };
    let snapshot = |id, known_probe_ids| NetworkEgressPeerSnapshot {
        peer_id: peer(id),
        known_probe_ids,
        ..Default::default()
    };
    for (ids, message) in [
        (vec![1, 1], "NETWORK_EGRESS_DUPLICATE_PROBE"),
        (vec![3], "NETWORK_EGRESS_UNKNOWN_PROBE"),
        (vec![3, 1, 1], "NETWORK_EGRESS_UNKNOWN_PROBE"),
        (vec![1, 1, 3], "NETWORK_EGRESS_DUPLICATE_PROBE"),
    ] {
        let token = prepare(&mut api);
        let error = api
            .plan_egress(NetworkEgressPlanRequest {
                token,
                peers: vec![snapshot(1, vec![]), snapshot(2, ids)],
            })
            .unwrap_err();
        assert_eq!(error.to_string(), message);
        assert!(api.drain_work(6, 10).effects.is_empty());
        let stale = api
            .plan_egress(NetworkEgressPlanRequest {
                token,
                peers: vec![],
            })
            .unwrap_err();
        assert_eq!(stale.to_string(), "NETWORK_EGRESS_STALE_TOKEN");
    }
    for (peer_snapshot, message) in [
        (snapshot(0, vec![3]), "NETWORK_EGRESS_UNKNOWN_PROBE"),
        (
            NetworkEgressPeerSnapshot {
                syncing: true,
                ..snapshot(9, vec![1, 1])
            },
            "NETWORK_EGRESS_DUPLICATE_PROBE",
        ),
    ] {
        let token = prepare(&mut api);
        let error = api
            .plan_egress(NetworkEgressPlanRequest {
                token,
                peers: vec![peer_snapshot],
            })
            .unwrap_err();
        assert_eq!(error.to_string(), message);
    }
    let token = prepare(&mut api);
    let error = api
        .plan_egress(NetworkEgressPlanRequest {
            token,
            peers: vec![snapshot(1, vec![]), snapshot(1, vec![3])],
        })
        .unwrap_err();
    assert_eq!(error.to_string(), "NETWORK_EGRESS_DUPLICATE_PEER");
    let token = prepare(&mut api);
    api.plan_egress(NetworkEgressPlanRequest {
        token,
        peers: vec![
            snapshot(1, vec![1, 0]),
            snapshot(2, vec![2]),
            snapshot(3, vec![2, 1]),
        ],
    })
    .unwrap();
    let sends = api.drain_work(6, 10).effects;
    assert_eq!(sends.len(), 2);
    for (id, expected) in [(1, vec![vec![1], vec![1]]), (2, vec![vec![2]])] {
        let send = sends.iter().find(|send| send.peer_id == peer(id)).unwrap();
        assert_eq!(
            decode_transaction_packet(&send.payload_bytes).unwrap().0,
            expected
        );
    }
}

#[test]
fn repeated_hash_across_rotated_accounts_uses_last_probe_for_each_peer() {
    let mut api = ConsensusNetworkApi::new();
    api.next_transaction_gossip_account = 1;
    let account = |sender, ids: [u8; 2]| TransactionGossipAccount {
        sender: [sender; 20].into(),
        transactions: ids
            .into_iter()
            .map(|id| crate::TransactionGossipEntry {
                hash: H256::from([id; 32]),
                transaction_rlp: vec![id],
            })
            .collect(),
    };
    let prepared = api
        .prepare_egress(
            NetworkEgressPrepareRequest {
                family: NETWORK_EGRESS_FAMILY_TRANSACTION_GOSSIP,
                transport_lane: 6,
                source_payload_id: 99,
                source_peer_id: peer(0),
                rebroadcast: false,
                object_hash: [0; 32],
                payload_bytes: Vec::new(),
                related_payload_bytes: Vec::new(),
            },
            vec![account(4, [1, 2]), account(5, [1, 3])],
            Vec::new(),
            77,
        )
        .unwrap();
    api.plan_egress(NetworkEgressPlanRequest {
        token: prepared.token,
        peers: vec![
            NetworkEgressPeerSnapshot {
                peer_id: peer(1),
                known_probe_ids: vec![2],
                ..Default::default()
            },
            NetworkEgressPeerSnapshot {
                peer_id: peer(2),
                known_probe_ids: vec![0],
                ..Default::default()
            },
        ],
    })
    .unwrap();
    let sends = api.drain_work(6, 10).effects;
    assert_eq!(sends.len(), 2);
    assert_eq!(sends[0].peer_id, peer(1));
    assert_eq!(sends[1].peer_id, peer(2));
    assert_eq!(
        decode_transaction_packet(&sends[0].payload_bytes)
            .unwrap()
            .0,
        vec![vec![3], vec![2]]
    );
    assert_eq!(
        decode_transaction_packet(&sends[1].payload_bytes)
            .unwrap()
            .0,
        vec![vec![1], vec![2], vec![1], vec![3]]
    );
}

#[test]
fn transaction_gossip_known_bits_cross_word_and_packet_boundaries() {
    let mut api = ConsensusNetworkApi::new();
    let hash_for = |id: u32| {
        let mut hash = [0; 32];
        hash[28..].copy_from_slice(&id.to_be_bytes());
        hash
    };
    let payload_for = |id: u32| rlp::encode(&id).to_vec();
    let transactions = (0..1_024_u32)
        .map(|id| crate::TransactionGossipEntry {
            hash: H256::from(hash_for(id)),
            transaction_rlp: payload_for(id),
        })
        .collect();
    let prepared = api
        .prepare_egress(
            NetworkEgressPrepareRequest {
                family: NETWORK_EGRESS_FAMILY_TRANSACTION_GOSSIP,
                transport_lane: 6,
                source_payload_id: 99,
                source_peer_id: peer(0),
                rebroadcast: false,
                object_hash: [0; 32],
                payload_bytes: Vec::new(),
                related_payload_bytes: Vec::new(),
            },
            vec![TransactionGossipAccount {
                sender: [3; 20].into(),
                transactions,
            }],
            Vec::new(),
            77,
        )
        .unwrap();
    let snapshot = |id, known_probe_ids| NetworkEgressPeerSnapshot {
        peer_id: peer(id),
        known_probe_ids,
        ..Default::default()
    };
    let planned = api
        .plan_egress(NetworkEgressPlanRequest {
            token: prepared.token,
            peers: vec![
                snapshot(0, vec![1_023]),
                NetworkEgressPeerSnapshot {
                    syncing: true,
                    ..snapshot(3, vec![511])
                },
                snapshot(1, (0..1_024).collect()),
                snapshot(2, (0..512).collect()),
            ],
        })
        .unwrap();
    assert_eq!(planned.queued_effect_count, 501);
    let sends = api.drain_work(6, 600).effects;
    assert_eq!(sends.len(), 1);
    assert_eq!(sends[0].peer_id, peer(2));
    let (full, hashes) = decode_transaction_packet(&sends[0].payload_bytes).unwrap();
    assert_eq!(full, (512..1_012_u32).map(payload_for).collect::<Vec<_>>());
    assert_eq!(hashes, (1_012..1_024_u32).map(hash_for).collect::<Vec<_>>());
}

#[test]
fn full_transaction_gossip_snapshot_fits_twelve_peer_effect_budget() {
    let mut api = ConsensusNetworkApi::new();
    let transactions = (0..5_500_u64)
        .map(|index| {
            let mut hash = [0; 32];
            hash[24..].copy_from_slice(&(index + 1).to_be_bytes());
            crate::TransactionGossipEntry {
                hash: H256::from(hash),
                transaction_rlp: vec![0x01],
            }
        })
        .collect();
    let prepared = api
        .prepare_egress(
            NetworkEgressPrepareRequest {
                family: NETWORK_EGRESS_FAMILY_TRANSACTION_GOSSIP,
                transport_lane: 6,
                source_payload_id: 99,
                source_peer_id: peer(0),
                rebroadcast: false,
                object_hash: [0; 32],
                payload_bytes: Vec::new(),
                related_payload_bytes: Vec::new(),
            },
            vec![TransactionGossipAccount {
                sender: [3; 20].into(),
                transactions,
            }],
            Vec::new(),
            77,
        )
        .unwrap();
    assert_eq!(prepared.probes.len(), 5_500);
    let peers = (1..=12)
        .map(|id| NetworkEgressPeerSnapshot {
            peer_id: peer(id),
            ..Default::default()
        })
        .collect();
    let decision = api
        .plan_egress(NetworkEgressPlanRequest {
            token: prepared.token,
            peers,
        })
        .unwrap();
    assert_eq!(decision.queued_effect_count, 12 * (500 + 1));
    assert_eq!(api.pending_effects.len(), 12 * (500 + 1));
    let first_send = api.pending_effects.front().unwrap();
    assert_eq!(first_send.kind, NETWORK_EFFECT_KIND_SEND_PACKET);
    let (full, hashes) = decode_transaction_packet(&first_send.payload_bytes).unwrap();
    assert_eq!(full.len(), 500);
    assert_eq!(hashes.len(), 5_000);
    assert_eq!(
        api.pending_effects
            .iter()
            .filter(|effect| {
                effect.kind == NETWORK_EFFECT_KIND_MARK_PEER_KNOWN
                    && effect.peer_id == first_send.peer_id
                    && effect.dependency_id == first_send.effect_id
            })
            .count(),
        500
    );
}

#[test]
#[ignore = "release transaction gossip planning benchmark"]
fn benchmark_transaction_gossip_plan() {
    use rustaxa_types::{keccak256, validator_signals::rpc::thread_cpu_ns};
    use std::time::Instant;

    let peers: u8 = std::env::var("RUSTAXA_T26_PEERS")
        .unwrap_or_else(|_| "5".to_owned())
        .parse()
        .unwrap();
    let known_percent: usize = std::env::var("RUSTAXA_T26_KNOWN")
        .unwrap_or_else(|_| "90".to_owned())
        .parse()
        .unwrap();
    let repetitions: usize = std::env::var("RUSTAXA_T26_REPS")
        .unwrap_or_else(|_| "32".to_owned())
        .parse()
        .unwrap();
    let probes: usize = std::env::var("RUSTAXA_T26_PROBES")
        .unwrap_or_else(|_| "5500".to_owned())
        .parse()
        .unwrap();
    assert!(
        (1..=12).contains(&peers)
            && known_percent <= 100
            && (1..=256).contains(&repetitions)
            && (128..=5_500).contains(&probes)
    );

    let mut accounts = Vec::with_capacity(128);
    let mut known_ids = Vec::new();
    let mut probe_id = 0_u32;
    for sender in 0..128_u64 {
        let mut address = [0; 20];
        address[12..].copy_from_slice(&(sender + 1).to_be_bytes());
        let count = probes / 128 + usize::from(sender < (probes % 128) as u64);
        let known = count * known_percent / 100
            + usize::from(
                probes != 5_500 && (sender * 37 % 100) < (count * known_percent % 100) as u64,
            );
        let mut transactions = Vec::with_capacity(count);
        for nonce in 0..count {
            let mut rlp = RlpStream::new_list(3);
            rlp.append(&sender);
            rlp.append(&(nonce as u64));
            rlp.append(&[0; 96].as_slice());
            let payload = rlp.out().to_vec();
            let hash = keccak256(&payload);
            transactions.push(crate::TransactionGossipEntry {
                hash,
                transaction_rlp: payload,
            });
            if nonce < known {
                known_ids.push(probe_id);
            }
            probe_id += 1;
        }
        accounts.push(TransactionGossipAccount {
            sender: address.into(),
            transactions,
        });
    }
    assert_eq!(probe_id as usize, probes);
    let peer_snapshots = (1..=peers)
        .map(|id| NetworkEgressPeerSnapshot {
            peer_id: peer(id),
            known_probe_ids: known_ids.clone(),
            ..Default::default()
        })
        .collect::<Vec<_>>();
    let mut api = ConsensusNetworkApi::new();
    let mut plan_cpu = 0_u64;
    let mut plan_wall = 0_u128;
    let mut effect_count = 0_u64;
    let mut packet_bytes = 0_u64;
    let profile_allocations = std::env::var_os("RUSTAXA_T26_ALLOC").is_some();
    let mut digests = Vec::with_capacity(repetitions * 32);
    for _ in 0..repetitions {
        let prepared = api
            .prepare_egress(
                NetworkEgressPrepareRequest {
                    family: NETWORK_EGRESS_FAMILY_TRANSACTION_GOSSIP,
                    transport_lane: 6,
                    source_payload_id: 99,
                    source_peer_id: peer(0),
                    rebroadcast: false,
                    object_hash: [0; 32],
                    payload_bytes: Vec::new(),
                    related_payload_bytes: Vec::new(),
                },
                accounts.clone(),
                Vec::new(),
                77,
            )
            .unwrap();
        assert_eq!(prepared.probes.len(), probes);
        let peers = peer_snapshots.clone();
        if profile_allocations {
            println!("STAGE t26_plan_begin 0");
        }
        let cpu = thread_cpu_ns().unwrap();
        let wall = Instant::now();
        let decision = api
            .plan_egress(NetworkEgressPlanRequest {
                token: prepared.token,
                peers,
            })
            .unwrap();
        plan_wall += wall.elapsed().as_nanos();
        plan_cpu += thread_cpu_ns().unwrap() - cpu;
        if profile_allocations {
            println!("STAGE t26_plan_end 0");
        }
        effect_count += u64::from(decision.queued_effect_count);
        let mut bytes = Vec::new();
        for effect in &api.pending_effects {
            if effect.kind == NETWORK_EFFECT_KIND_SEND_PACKET {
                packet_bytes += effect.payload_bytes.len() as u64;
            }
            bytes.extend_from_slice(&effect.effect_id.to_be_bytes());
            bytes.extend_from_slice(&effect.source_payload_id.to_be_bytes());
            bytes.extend_from_slice(&effect.transport_lane.to_be_bytes());
            bytes.extend_from_slice(&effect.peer_id);
            bytes.push(effect.kind);
            bytes.extend_from_slice(&effect.packet_kind.to_be_bytes());
            bytes.extend_from_slice(&effect.object_hash);
            bytes.push(effect.object_kind);
            bytes.push(effect.sync_kind);
            bytes.extend_from_slice(&effect.sync_start.to_be_bytes());
            bytes.push(effect.reason_code);
            bytes.extend_from_slice(&effect.dependency_id.to_be_bytes());
            bytes.extend_from_slice(&effect.period.to_be_bytes());
            bytes.extend_from_slice(&effect.round.to_be_bytes());
            bytes.extend_from_slice(&(effect.payload_bytes.len() as u64).to_be_bytes());
            bytes.extend_from_slice(&effect.payload_bytes);
        }
        digests.extend_from_slice(keccak256(&bytes).as_bytes());
        api.pending_effects.clear();
    }
    println!(
        "T26_PLAN peers={peers} known={known_percent} reps={repetitions} probes={probes} effects={effect_count} packet_bytes={packet_bytes} cpu_ns={plan_cpu} wall_ns={plan_wall} digest={:#x}",
        keccak256(&digests)
    );
}
