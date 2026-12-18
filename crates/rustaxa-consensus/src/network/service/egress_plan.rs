//! Plans exact peer packets and chains known marks to each successful send.

use super::*;

impl ConsensusNetworkApi {
    pub(super) fn plan_egress(
        &mut self,
        request: NetworkEgressPlanRequest,
    ) -> Result<NetworkIngressDecision> {
        let pending = self
            .pending_egress
            .remove(&request.token)
            .ok_or_else(|| anyhow!("NETWORK_EGRESS_STALE_TOKEN"))?;
        let mut unique_peers = HashSet::new();
        let probe_count = pending.probes.len() as u32;
        let transaction_gossip = matches!(
            &pending.payload,
            PendingNetworkEgressPayload::TransactionGossip { .. }
        );
        let mut gossip_known = if transaction_gossip {
            Vec::with_capacity(request.peers.len())
        } else {
            Vec::new()
        };
        for peer in &request.peers {
            ensure!(
                unique_peers.insert(peer.peer_id),
                "NETWORK_EGRESS_DUPLICATE_PEER"
            );
            if transaction_gossip {
                let mut known = if peer.known_probe_ids.is_empty() {
                    Vec::new()
                } else {
                    vec![0_u64; pending.probes.len().div_ceil(64)]
                };
                for probe_id in &peer.known_probe_ids {
                    ensure!(*probe_id < probe_count, "NETWORK_EGRESS_UNKNOWN_PROBE");
                    let word = &mut known[*probe_id as usize / 64];
                    let bit = 1_u64 << (*probe_id % 64);
                    ensure!(*word & bit == 0, "NETWORK_EGRESS_DUPLICATE_PROBE");
                    *word |= bit;
                }
                gossip_known.push(known);
            } else {
                let mut unique_probes = HashSet::new();
                for probe_id in &peer.known_probe_ids {
                    ensure!(*probe_id < probe_count, "NETWORK_EGRESS_UNKNOWN_PROBE");
                    ensure!(
                        unique_probes.insert(*probe_id),
                        "NETWORK_EGRESS_DUPLICATE_PROBE"
                    );
                }
            }
        }
        let before = self.pending_effects.len();
        let maximum_sends_per_peer = match &pending.payload {
            PendingNetworkEgressPayload::PbftVotesBundle { votes, .. } => {
                votes.len().div_ceil(MAX_VOTES_PER_BUNDLE_PACKET)
            }
            _ => 1,
        };
        let maximum_marks_per_peer = match &pending.payload {
            PendingNetworkEgressPayload::TransactionGossip { .. } => pending
                .probes
                .len()
                .min(super::transaction_packets::MAX_TRANSACTIONS_PER_PACKET),
            _ => pending.probes.len(),
        };
        let maximum_new_effects = request
            .peers
            .len()
            .saturating_mul(maximum_marks_per_peer.saturating_add(maximum_sends_per_peer));
        ensure!(
            self.pending_effects
                .len()
                .saturating_add(maximum_new_effects)
                <= MAX_QUEUED_EGRESS_EFFECTS,
            "NETWORK_EGRESS_EFFECT_LIMIT"
        );
        match pending.payload {
            PendingNetworkEgressPayload::PbftVote {
                vote_rlp,
                block_rlp,
                vote_hash,
                block_hash,
                period,
                finalized_period,
            } => {
                for peer in request.peers {
                    if peer.syncing
                        || peer.peer_id == pending.source_peer_id
                        || (!pending.rebroadcast && peer.known_probe_ids.contains(&0))
                    {
                        continue;
                    }
                    let include_block = !block_rlp.is_empty()
                        && (pending.rebroadcast || !peer.known_probe_ids.contains(&1));
                    let packet = encode_pbft_vote_egress_packet(
                        &vote_rlp,
                        include_block.then_some(block_rlp.as_slice()),
                        finalized_period,
                    );
                    let send_id = self.enqueue_exact_egress_send(
                        pending.transport_lane,
                        pending.source_payload_id,
                        peer.peer_id,
                        NETWORK_PACKET_KIND_PBFT_VOTE,
                        packet,
                        EgressObjectIdentity {
                            object_kind: NETWORK_OBJECT_KIND_PBFT_VOTE,
                            object_hash: vote_hash,
                            period,
                        },
                    );
                    self.enqueue_egress_known_mark(
                        pending.transport_lane,
                        pending.source_payload_id,
                        peer.peer_id,
                        send_id,
                        NETWORK_OBJECT_KIND_PBFT_VOTE,
                        vote_hash,
                    );
                    if include_block {
                        self.enqueue_egress_known_mark(
                            pending.transport_lane,
                            pending.source_payload_id,
                            peer.peer_id,
                            send_id,
                            NETWORK_OBJECT_KIND_PBFT_BLOCK,
                            block_hash,
                        );
                    }
                }
            }
            PendingNetworkEgressPayload::PbftVotesBundle {
                votes,
                block_hash,
                period,
                round,
                step,
            } => {
                for peer in request.peers {
                    if peer.syncing || peer.peer_id == pending.source_peer_id {
                        continue;
                    }
                    let selected;
                    let peer_votes = if pending.rebroadcast || peer.known_probe_ids.is_empty() {
                        &votes[..]
                    } else {
                        let known: HashSet<_> = peer.known_probe_ids.into_iter().collect();
                        selected = votes
                            .iter()
                            .enumerate()
                            .filter(|(index, _)| !known.contains(&(*index as u32)))
                            .map(|(_, vote)| vote.clone())
                            .collect::<Vec<_>>();
                        &selected
                    };
                    for chunk in peer_votes.chunks(MAX_VOTES_PER_BUNDLE_PACKET) {
                        let bundle = build_optimized_pbft_vote_bundle(
                            chunk, block_hash, period, round, step,
                        )?;
                        let mut packet = RlpStream::new_list(1);
                        packet.append_raw(&bundle.bundle_rlp, 1);
                        let send_id = self.enqueue_exact_egress_send(
                            pending.transport_lane,
                            pending.source_payload_id,
                            peer.peer_id,
                            NETWORK_PACKET_KIND_PBFT_VOTES_BUNDLE,
                            packet.out().to_vec(),
                            EgressObjectIdentity {
                                object_kind: NETWORK_OBJECT_KIND_PBFT_VOTE,
                                object_hash: [0; 32],
                                period,
                            },
                        );
                        for vote in chunk {
                            self.enqueue_egress_known_mark(
                                pending.transport_lane,
                                pending.source_payload_id,
                                peer.peer_id,
                                send_id,
                                NETWORK_OBJECT_KIND_PBFT_VOTE,
                                vote.hash.to_fixed_bytes(),
                            );
                        }
                    }
                }
            }
            PendingNetworkEgressPayload::PillarVote {
                vote_rlp,
                vote_hash,
                period,
            } => {
                let mut packet = RlpStream::new_list(1);
                packet.append_raw(&vote_rlp, 1);
                let packet = packet.out().to_vec();
                for peer in request.peers {
                    if peer.syncing
                        || peer.peer_id == pending.source_peer_id
                        || (!pending.rebroadcast && peer.known_probe_ids.contains(&0))
                    {
                        continue;
                    }
                    let send_id = self.enqueue_exact_egress_send(
                        pending.transport_lane,
                        pending.source_payload_id,
                        peer.peer_id,
                        NETWORK_PACKET_KIND_PILLAR_VOTE,
                        packet.clone(),
                        EgressObjectIdentity {
                            object_kind: NETWORK_OBJECT_KIND_PILLAR_VOTE,
                            object_hash: vote_hash,
                            period,
                        },
                    );
                    self.enqueue_egress_known_mark(
                        pending.transport_lane,
                        pending.source_payload_id,
                        peer.peer_id,
                        send_id,
                        NETWORK_OBJECT_KIND_PILLAR_VOTE,
                        vote_hash,
                    );
                }
            }
            PendingNetworkEgressPayload::DagBlock {
                block_rlp,
                block_hash,
                transactions,
            } => {
                for peer in request.peers {
                    if peer.syncing
                        || peer.peer_id == pending.source_peer_id
                        || peer.known_probe_ids.contains(&0)
                    {
                        continue;
                    }
                    let known = peer.known_probe_ids.into_iter().collect::<HashSet<_>>();
                    let selected_transactions = transactions
                        .iter()
                        .enumerate()
                        .filter(|(index, _)| !known.contains(&((*index + 1) as u32)))
                        .collect::<Vec<_>>();
                    let mut packet = RlpStream::new_list(2);
                    packet.begin_list(selected_transactions.len());
                    for (_, transaction) in &selected_transactions {
                        packet.append_raw(&transaction.transaction_rlp, 1);
                    }
                    packet.append_raw(&block_rlp, 1);
                    let send_id = self.enqueue_exact_egress_send(
                        pending.transport_lane,
                        pending.source_payload_id,
                        peer.peer_id,
                        NETWORK_PACKET_KIND_DAG_BLOCK,
                        packet.out().to_vec(),
                        EgressObjectIdentity {
                            object_kind: NETWORK_OBJECT_KIND_DAG_BLOCK,
                            object_hash: block_hash,
                            period: 0,
                        },
                    );
                    self.enqueue_egress_known_mark(
                        pending.transport_lane,
                        pending.source_payload_id,
                        peer.peer_id,
                        send_id,
                        NETWORK_OBJECT_KIND_DAG_BLOCK,
                        block_hash,
                    );
                    for (_, transaction) in selected_transactions {
                        self.enqueue_egress_known_mark(
                            pending.transport_lane,
                            pending.source_payload_id,
                            peer.peer_id,
                            send_id,
                            NETWORK_OBJECT_KIND_TRANSACTION,
                            transaction.hash.to_fixed_bytes(),
                        );
                    }
                }
            }
            PendingNetworkEgressPayload::TransactionGossip { accounts } => {
                // Preparation numbers probes in account order. For repeated
                // hashes only the last probe controls peer knowledge.
                let last_probe_ids = if gossip_known.iter().any(|known| !known.is_empty()) {
                    let last = pending
                        .probes
                        .iter()
                        .map(|probe| (probe.object_hash, probe.probe_id))
                        .collect::<HashMap<_, _>>();
                    pending
                        .probes
                        .iter()
                        .map(|probe| last[&probe.object_hash])
                        .collect::<Vec<_>>()
                } else {
                    Vec::new()
                };
                let peers = request
                    .peers
                    .into_iter()
                    .zip(gossip_known)
                    .filter(|(peer, _)| !peer.syncing && peer.peer_id != pending.source_peer_id)
                    .map(|(peer, known)| (peer.peer_id, known))
                    .collect();
                self.enqueue_transaction_gossip(
                    pending.transport_lane,
                    pending.source_payload_id,
                    peers,
                    accounts,
                    &last_probe_ids,
                );
            }
            PendingNetworkEgressPayload::PillarVotesRequest {
                period,
                pillar_block_hash,
                local_pbft_syncing_period,
            } => {
                if let Some(peer) = request
                    .peers
                    .into_iter()
                    .filter(|peer| {
                        !peer.syncing
                            && (!peer.is_light_node
                                || local_pbft_syncing_period
                                    .saturating_add(peer.light_node_history)
                                    >= peer.pbft_chain_size)
                    })
                    .max_by(|left, right| {
                        left.pbft_chain_size
                            .cmp(&right.pbft_chain_size)
                            .then_with(|| left.dag_level.cmp(&right.dag_level))
                            .then_with(|| right.peer_id.cmp(&left.peer_id))
                            .then_with(|| right.transport_lane.cmp(&left.transport_lane))
                    })
                {
                    self.enqueue_effect(NetworkEffect {
                        effect_id: 0,
                        source_payload_id: pending.source_payload_id,
                        transport_lane: peer.transport_lane,
                        kind: NETWORK_EFFECT_KIND_SEND_PACKET,
                        peer_id: peer.peer_id,
                        packet_kind: NETWORK_PACKET_KIND_GET_PILLAR_VOTES_BUNDLE,
                        payload_bytes: encode_get_pillar_votes_bundle_packet(
                            period,
                            pillar_block_hash,
                        ),
                        object_kind: NETWORK_OBJECT_KIND_PILLAR_VOTE,
                        object_hash: pillar_block_hash,
                        sync_kind: 0,
                        sync_start: 0,
                        reason_code: 0,
                        dependency_id: 0,
                        period,
                        round: 0,
                    });
                }
            }
        }
        Ok(NetworkIngressDecision {
            payload_id: pending.source_payload_id,
            payload_accepted: true,
            routed: true,
            status: NETWORK_INGRESS_STATUS_ACCEPTED,
            error_code: String::new(),
            queued_effect_count: (self.pending_effects.len() - before) as u32,
            application_effect_id: 0,
        })
    }

    fn enqueue_exact_egress_send(
        &mut self,
        transport_lane: u32,
        source_payload_id: u64,
        peer_id: [u8; 64],
        packet_kind: u32,
        payload_bytes: Vec<u8>,
        object: EgressObjectIdentity,
    ) -> u64 {
        let EgressObjectIdentity {
            object_kind,
            object_hash,
            period,
        } = object;

        self.enqueue_effect(NetworkEffect {
            effect_id: 0,
            source_payload_id,
            transport_lane,
            kind: NETWORK_EFFECT_KIND_SEND_PACKET,
            peer_id,
            packet_kind,
            payload_bytes,
            object_kind,
            object_hash,
            sync_kind: 0,
            sync_start: 0,
            reason_code: 0,
            dependency_id: 0,
            period,
            round: 0,
        })
    }

    fn enqueue_egress_known_mark(
        &mut self,
        transport_lane: u32,
        source_payload_id: u64,
        peer_id: [u8; 64],
        dependency_id: u64,
        object_kind: u8,
        object_hash: [u8; 32],
    ) {
        self.enqueue_effect(NetworkEffect {
            effect_id: 0,
            source_payload_id,
            transport_lane,
            kind: NETWORK_EFFECT_KIND_MARK_PEER_KNOWN,
            peer_id,
            packet_kind: 0,
            payload_bytes: Vec::new(),
            object_kind,
            object_hash,
            sync_kind: 0,
            sync_start: 0,
            reason_code: 0,
            dependency_id,
            period: 0,
            round: 0,
        });
    }
}
