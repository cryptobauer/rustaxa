//! Captures bounded egress payloads and prepares lane-correlated probe requests.

use super::*;

impl ConsensusNetworkService {
    /// Prepares one bounded application-owned egress operation and returns the
    /// exact object identities whose peer-known state transport must snapshot.
    /// Canonical decoding and packet-family validation complete before the
    /// one-shot token is published; the retained state is capped and is never
    /// an externally readable payload handle.
    pub fn prepare_egress(
        &self,
        request: NetworkEgressPrepareRequest,
        transaction_accounts: Vec<TransactionGossipAccount>,
        dag_transactions: Vec<crate::TransactionGossipEntry>,
    ) -> Result<NetworkEgressPreparation> {
        let finalized_period = self.chain.try_head()?.size;
        self.lock_api()?.prepare_egress(
            request,
            transaction_accounts,
            dag_transactions,
            finalized_period,
        )
    }

    /// Consumes one prepared operation using an immutable authenticated peer
    /// snapshot. Native policy selects every exact target, constructs complete
    /// packet bytes, and queues only exact sends plus send-dependent marks.
    pub fn plan_egress(&self, request: NetworkEgressPlanRequest) -> Result<NetworkIngressDecision> {
        self.lock_api()?.plan_egress(request)
    }

    pub(crate) fn plan_proposal_egress(
        &self,
        request: NetworkEgressPlanRequest,
    ) -> Result<NetworkIngressDecision> {
        let mut api = self.lock_api()?;
        let before = api.pending_effects.len();
        let result = api.plan_egress(request);
        if result.is_err() {
            api.pending_effects.truncate(before);
        } else {
            let ids: Vec<_> = api
                .pending_effects
                .iter()
                .skip(before)
                .map(|effect| effect.effect_id)
                .collect();
            api.proposal_egress_effects.extend(ids);
        }
        result
    }

    /// Cancels one undrained preparation. Unknown/stale tokens are harmless.
    pub fn cancel_egress(&self, token: u64) -> Result<bool> {
        Ok(self.lock_api()?.pending_egress.remove(&token).is_some())
    }

    pub(crate) fn proposal_egress_token(&self, token: u64) -> Result<bool> {
        Ok(self
            .lock_api()?
            .pending_egress
            .get(&token)
            .is_some_and(|egress| {
                egress.source_peer_id == [0; 64]
                    && matches!(
                        egress.payload,
                        PendingNetworkEgressPayload::DagBlock { .. }
                            | PendingNetworkEgressPayload::PbftVote { .. }
                            | PendingNetworkEgressPayload::PbftVotesBundle { .. }
                            | PendingNetworkEgressPayload::PillarVote { .. }
                    )
            }))
    }

    pub(crate) fn check_proposal_egress_slot(&self, lane: u32, payload: u64) -> Result<()> {
        let api = self.lock_api()?;
        ensure!(
            !api.pending_egress.values().any(|pending| {
                pending.transport_lane == lane && pending.source_payload_id == payload
            }) && !api
                .pending_effects
                .iter()
                .chain(api.outstanding_effects.values())
                .any(|effect| {
                    effect.transport_lane == lane && effect.source_payload_id == payload
                }),
            "PRODUCTION_PROPOSAL_EGRESS_SLOT_IN_USE"
        );
        Ok(())
    }
}

impl ConsensusNetworkApi {
    pub(super) fn prepare_egress(
        &mut self,
        request: NetworkEgressPrepareRequest,
        transaction_accounts: Vec<TransactionGossipAccount>,
        dag_transactions: Vec<crate::TransactionGossipEntry>,
        finalized_period: u64,
    ) -> Result<NetworkEgressPreparation> {
        ensure!(
            self.pending_egress.len() < MAX_PENDING_EGRESS_OPERATIONS,
            "NETWORK_EGRESS_PREPARATION_LIMIT"
        );
        let (payload, probes) = match request.family {
            NETWORK_EGRESS_FAMILY_PBFT_VOTE => {
                let (vote_rlp, related_payload_bytes) = if request.source_peer_id == [0; 64] {
                    (
                        request.payload_bytes.clone(),
                        request.related_payload_bytes.clone(),
                    )
                } else {
                    let decoded = decode_pbft_vote_packet(&request.payload_bytes)
                        .context("NETWORK_EGRESS_PBFT_VOTE_PACKET_MALFORMED")?;
                    (decoded.vote_rlp, decoded.pbft_block_rlp.unwrap_or_default())
                };
                let vote = inspect_canonical_pbft_vote(&vote_rlp)
                    .context("NETWORK_EGRESS_PBFT_VOTE_MALFORMED")?;
                ensure!(
                    vote.signature_valid,
                    "NETWORK_EGRESS_PBFT_VOTE_INVALID_SIGNATURE"
                );
                let mut probes = vec![NetworkEgressProbe {
                    probe_id: 0,
                    object_kind: NETWORK_OBJECT_KIND_PBFT_VOTE,
                    object_hash: vote.vote_hash.to_fixed_bytes(),
                }];
                let (block_hash, block_period) = if related_payload_bytes.is_empty() {
                    ([0; 32], 0)
                } else {
                    let link =
                        PbftBlockLink::try_from(SignedPbftBlockRlp::new(&related_payload_bytes))
                            .context("NETWORK_EGRESS_PBFT_BLOCK_MALFORMED")?;
                    ensure!(
                        link.block_hash == vote.block_hash,
                        "NETWORK_EGRESS_PBFT_BLOCK_IDENTITY_MISMATCH"
                    );
                    probes.push(NetworkEgressProbe {
                        probe_id: 1,
                        object_kind: NETWORK_OBJECT_KIND_PBFT_BLOCK,
                        object_hash: link.block_hash.to_fixed_bytes(),
                    });
                    (link.block_hash.to_fixed_bytes(), link.period)
                };
                (
                    PendingNetworkEgressPayload::PbftVote {
                        vote_rlp,
                        block_rlp: related_payload_bytes,
                        vote_hash: vote.vote_hash.to_fixed_bytes(),
                        block_hash,
                        period: block_period,
                        finalized_period,
                    },
                    probes,
                )
            }
            NETWORK_EGRESS_FAMILY_PBFT_VOTES_BUNDLE => {
                let packet_rlp = if request.source_peer_id == [0; 64] {
                    let mut outer = RlpStream::new_list(1);
                    outer.append_raw(&request.payload_bytes, 1);
                    outer.out().to_vec()
                } else {
                    request.payload_bytes.clone()
                };
                let vote_rlps = decode_pbft_votes_bundle_packet_with_limit(
                    &packet_rlp,
                    MAX_EGRESS_OBJECT_PROBES,
                )
                .context("NETWORK_EGRESS_PBFT_BUNDLE_MALFORMED")?;
                let mut probes = Vec::with_capacity(vote_rlps.len());
                let mut votes = Vec::with_capacity(vote_rlps.len());
                let mut period = 0;
                let mut round = 0;
                for (index, vote_rlp) in vote_rlps.into_iter().enumerate() {
                    let inspected = inspect_canonical_pbft_vote(&vote_rlp)
                        .context("NETWORK_EGRESS_PBFT_BUNDLE_MEMBER_MALFORMED")?;
                    ensure!(
                        inspected.signature_valid,
                        "NETWORK_EGRESS_PBFT_BUNDLE_MEMBER_INVALID_SIGNATURE"
                    );
                    period = inspected.period;
                    round = inspected.round;
                    probes.push(NetworkEgressProbe {
                        probe_id: index as u32,
                        object_kind: NETWORK_OBJECT_KIND_PBFT_VOTE,
                        object_hash: inspected.vote_hash.to_fixed_bytes(),
                    });
                    votes.push(PbftVotePayloadRecord {
                        hash: inspected.vote_hash,
                        vote_rlp,
                    });
                }
                (
                    PendingNetworkEgressPayload::PbftVotesBundle {
                        votes,
                        period,
                        round,
                    },
                    probes,
                )
            }
            NETWORK_EGRESS_FAMILY_PILLAR_VOTE => {
                let vote_rlp = if request.source_peer_id == [0; 64] {
                    request.payload_bytes.clone()
                } else {
                    decode_single_wrapped_packet(&request.payload_bytes)
                        .context("NETWORK_EGRESS_PILLAR_VOTE_PACKET_MALFORMED")?
                };
                let inspected = inspect_pillar_vote_from_rlp(&vote_rlp)
                    .context("NETWORK_EGRESS_PILLAR_VOTE_MALFORMED")?;
                ensure!(
                    inspected.signature_valid,
                    "NETWORK_EGRESS_PILLAR_VOTE_INVALID_SIGNATURE"
                );
                let vote_hash = inspected.vote_hash.to_fixed_bytes();
                (
                    PendingNetworkEgressPayload::PillarVote {
                        vote_rlp,
                        vote_hash,
                        period: inspected.period,
                    },
                    vec![NetworkEgressProbe {
                        probe_id: 0,
                        object_kind: NETWORK_OBJECT_KIND_PILLAR_VOTE,
                        object_hash: vote_hash,
                    }],
                )
            }
            NETWORK_EGRESS_FAMILY_DAG_BLOCK => {
                ensure!(
                    !request.payload_bytes.is_empty(),
                    "NETWORK_EGRESS_DAG_BLOCK_MALFORMED"
                );
                ensure!(
                    request.object_hash != [0; 32],
                    "NETWORK_EGRESS_DAG_HASH_MISSING"
                );
                let mut probes = vec![NetworkEgressProbe {
                    probe_id: 0,
                    object_kind: NETWORK_OBJECT_KIND_DAG_BLOCK,
                    object_hash: request.object_hash,
                }];
                probes.extend(
                    dag_transactions
                        .iter()
                        .enumerate()
                        .map(|(index, transaction)| NetworkEgressProbe {
                            probe_id: (index + 1) as u32,
                            object_kind: NETWORK_OBJECT_KIND_TRANSACTION,
                            object_hash: transaction.hash.to_fixed_bytes(),
                        }),
                );
                (
                    PendingNetworkEgressPayload::DagBlock {
                        block_rlp: request.payload_bytes.clone(),
                        block_hash: request.object_hash,
                        transactions: dag_transactions,
                    },
                    probes,
                )
            }
            NETWORK_EGRESS_FAMILY_TRANSACTION_GOSSIP => {
                let accounts = if request.payload_bytes.is_empty() {
                    transaction_accounts
                } else {
                    let (transactions, _) = decode_transaction_packet(&request.payload_bytes)
                        .map_err(|_| anyhow!("NETWORK_EGRESS_TRANSACTION_PACKET_MALFORMED"))?;
                    let mut grouped = Vec::<TransactionGossipAccount>::new();
                    for transaction_rlp in transactions {
                        let envelope = LegacyTransactionEnvelope::decode(&transaction_rlp)
                            .context("NETWORK_EGRESS_TRANSACTION_MALFORMED")?;
                        let sender = envelope
                            .sender
                            .ok_or_else(|| anyhow!("NETWORK_EGRESS_TRANSACTION_SENDER_MISSING"))?;
                        if let Some(account) =
                            grouped.iter_mut().find(|account| account.sender == sender)
                        {
                            account.transactions.push(crate::TransactionGossipEntry {
                                hash: envelope.hash,
                                transaction_rlp,
                            });
                        } else {
                            grouped.push(TransactionGossipAccount {
                                sender,
                                transactions: vec![crate::TransactionGossipEntry {
                                    hash: envelope.hash,
                                    transaction_rlp,
                                }],
                            });
                        }
                    }
                    grouped
                };
                let probes = accounts
                    .iter()
                    .flat_map(|account| account.transactions.iter())
                    .enumerate()
                    .map(|(index, transaction)| NetworkEgressProbe {
                        probe_id: index as u32,
                        object_kind: NETWORK_OBJECT_KIND_TRANSACTION,
                        object_hash: transaction.hash.to_fixed_bytes(),
                    })
                    .collect();
                (
                    PendingNetworkEgressPayload::TransactionGossip { accounts },
                    probes,
                )
            }
            NETWORK_EGRESS_FAMILY_PILLAR_VOTES_REQUEST => {
                ensure!(
                    request.payload_bytes.len() == 8,
                    "NETWORK_PILLAR_VOTES_REQUEST_PERIOD_MALFORMED"
                );
                ensure!(
                    request.related_payload_bytes.len() == 8,
                    "NETWORK_PILLAR_VOTES_REQUEST_CURSOR_MALFORMED"
                );
                let period = u64::from_be_bytes(request.payload_bytes.as_slice().try_into()?);
                let local_pbft_syncing_period =
                    u64::from_be_bytes(request.related_payload_bytes.as_slice().try_into()?);
                let inactive = self.ficus_activation_period == u64::MAX
                    || period < self.ficus_activation_period;
                let first_pillar_period = if self.ficus_activation_period == 0 {
                    self.pillar_blocks_interval
                } else {
                    self.ficus_activation_period
                };
                ensure!(
                    !inactive
                        && period >= first_pillar_period
                        && period % self.pillar_blocks_interval == 1,
                    "NETWORK_PILLAR_VOTES_OUTBOUND_INVALID_PERIOD"
                );
                (
                    PendingNetworkEgressPayload::PillarVotesRequest {
                        period,
                        pillar_block_hash: request.object_hash,
                        local_pbft_syncing_period,
                    },
                    Vec::new(),
                )
            }
            _ => return Err(anyhow!("NETWORK_EGRESS_FAMILY_UNSUPPORTED")),
        };
        let token = self.next_egress_token;
        self.next_egress_token = self
            .next_egress_token
            .checked_add(1)
            .ok_or_else(|| anyhow!("NETWORK_EGRESS_TOKEN_EXHAUSTED"))?;
        self.pending_egress.insert(
            token,
            PendingNetworkEgress {
                transport_lane: request.transport_lane,
                source_payload_id: request.source_payload_id,
                source_peer_id: request.source_peer_id,
                rebroadcast: request.rebroadcast,
                probes: probes.clone(),
                payload,
            },
        );
        Ok(NetworkEgressPreparation { token, probes })
    }
}
