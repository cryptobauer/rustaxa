//! Decodes canonical PBFT vote packet facts and admits votes in protocol order.

use super::*;

/// Scalar context for authoritative PBFT vote ingress through the network API.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkPbftVoteIngressContext {
    /// Existing side-effect-free PBFT vote ingress context.
    pub ingress: PbftVoteIngressContext,
    /// Tarcap version/lane that owns any effects emitted for this vote.
    pub transport_lane: u32,
    /// Sending peer id. The network executor uses this for sync/report effects.
    pub peer_id: [u8; 64],
    /// Peer PBFT chain size known by tarcap at ingress time.
    pub peer_pbft_chain_size: u64,
    /// Optional network-owned source payload id for effect correlation.
    pub source_payload_id: u64,
    /// Whether vote admission should be routed through Rust-owned effects.
    pub enqueue_admission: bool,
    /// Canonical vote hash for admission and gossip effects.
    pub vote_hash: [u8; 32],
    /// Canonical serialized vote bytes for admission.
    pub vote_rlp: Vec<u8>,
    /// Optional canonical PBFT block bytes attached to a propose vote.
    pub pbft_block_rlp: Vec<u8>,
    /// Optional PBFT block hash matching `pbft_block_rlp`.
    pub pbft_block_hash: [u8; 32],
    /// Optional PBFT block period matching `pbft_block_rlp`.
    pub pbft_block_period: u64,
}

/// Canonical consensus-packet ingress plus the compact live policy snapshot.
///
/// `packet_rlp` is the complete tarcap packet payload, including its outer
/// family wrapper. Rust decodes every vote, optional proposed block, optimized
/// bundle member, and recovered voter from these bytes. Network-owned timer
/// reservations remain booleans because the physical scheduler owns their
/// clocks; all other fields are immutable consensus-window facts.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkConsensusPacketRequest {
    pub transport_lane: u32,
    pub peer_id: [u8; 64],
    pub peer_pbft_chain_size: u64,
    pub source_payload_id: u64,
    pub packet_rlp: Vec<u8>,
    pub current_period: u64,
    pub current_round: u64,
    pub current_step: u64,
    pub max_future_period_delta: u64,
    pub max_future_round_delta: u64,
    pub max_future_step_delta: u64,
    pub validate_max_round_step: bool,
    pub can_request_pbft_sync: bool,
    pub can_request_next_votes_sync: bool,
}

/// Composed native result for one PBFT vote arriving from tarcap.
///
/// Routing and authoritative vote admission complete before this value is
/// returned. `admission` is absent for a routing rejection or for a bundle
/// member cancelled after an earlier member produced a slashing conflict.
/// Network transport follow-ups are queued by the same root operation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkPbftVoteAdmissionOutcome {
    /// Packet-family routing decision.
    pub decision: NetworkIngressDecision,
    /// Native admission result when the vote reached the PBFT task.
    pub admission: Option<crate::PbftVoteAdmissionWithSlashingResult>,
}

/// Terminal result for one canonical PBFT vote-family packet.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkPbftVotePacketReport {
    /// One terminal outcome for a single packet, or one per admitted bundle member.
    pub outcomes: Vec<NetworkPbftVoteAdmissionOutcome>,
    /// Whether a single-vote packet carried the optional proposed-block payload.
    pub has_peer_pbft_chain_size: bool,
    /// Peer chain size carried beside the optional proposed block.
    pub peer_pbft_chain_size: u64,
    /// Canonical inner bundle containing only members selected for rebroadcast.
    pub egress_payload_bytes: Vec<u8>,
}

fn pbft_vote_ingress_fact(inspection: &crate::PbftCanonicalVoteInspection) -> PbftVoteIngressFact {
    PbftVoteIngressFact {
        period: inspection.period,
        round: inspection.round,
        step: inspection.step,
        vote_type: inspection.vote_type,
    }
}

fn pbft_vote_packet_context(
    request: &NetworkConsensusPacketRequest,
    inspection: &crate::PbftCanonicalVoteInspection,
    vote_rlp: Vec<u8>,
) -> NetworkPbftVoteIngressContext {
    NetworkPbftVoteIngressContext {
        ingress: PbftVoteIngressContext {
            current_period: request.current_period,
            current_round: request.current_round,
            current_step: request.current_step,
            max_future_period_delta: request.max_future_period_delta,
            max_future_round_delta: request.max_future_round_delta,
            max_future_step_delta: request.max_future_step_delta,
            validate_max_round_step: request.validate_max_round_step,
            source_peer_is_voter: request.peer_id == inspection.recovered_public_key,
            can_request_pbft_sync: request.can_request_pbft_sync,
            can_request_next_votes_sync: request.can_request_next_votes_sync,
        },
        transport_lane: request.transport_lane,
        peer_id: request.peer_id,
        peer_pbft_chain_size: request.peer_pbft_chain_size,
        source_payload_id: request.source_payload_id,
        enqueue_admission: true,
        vote_hash: inspection.vote_hash.to_fixed_bytes(),
        vote_rlp,
        pbft_block_rlp: Vec::new(),
        pbft_block_hash: [0; 32],
        pbft_block_period: 0,
    }
}

pub(super) const fn pbft_vote_ingress_error_code(status: PbftVoteIngressStatus) -> &'static str {
    match status {
        PbftVoteIngressStatus::Accepted => "",
        PbftVoteIngressStatus::Irrelevant => "PBFT_VOTE_INGRESS_IRRELEVANT",
        PbftVoteIngressStatus::InvalidPeriodTooSmall => {
            "PBFT_VOTE_INGRESS_INVALID_PERIOD_TOO_SMALL"
        }
        PbftVoteIngressStatus::InvalidPeriodTooBig => "PBFT_VOTE_INGRESS_INVALID_PERIOD_TOO_BIG",
        PbftVoteIngressStatus::InvalidRoundTooSmall => "PBFT_VOTE_INGRESS_INVALID_ROUND_TOO_SMALL",
        PbftVoteIngressStatus::InvalidRoundTooBig => "PBFT_VOTE_INGRESS_INVALID_ROUND_TOO_BIG",
        PbftVoteIngressStatus::InvalidStepTooBig => "PBFT_VOTE_INGRESS_INVALID_STEP_TOO_BIG",
        PbftVoteIngressStatus::UnsupportedBundleProposeVote => {
            "PBFT_VOTE_INGRESS_UNSUPPORTED_BUNDLE_PROPOSE_VOTE"
        }
        PbftVoteIngressStatus::BundleVoteMismatch => "PBFT_VOTE_INGRESS_BUNDLE_VOTE_MISMATCH",
    }
}

impl ConsensusNetworkService {
    /// Routes one PBFT vote and appends its ordered network/application effects.
    pub fn ingest_pbft_vote(
        &self,
        fact: PbftVoteIngressFact,
        context: NetworkPbftVoteIngressContext,
    ) -> Result<NetworkIngressDecision> {
        Ok(self.lock_api()?.ingest_pbft_vote(fact, context))
    }

    /// Routes and authoritatively admits one PBFT vote through root siblings.
    ///
    /// The network lock is released before PBFT validation, FinalChain reads,
    /// or persistence. On return no vote-admission application effect remains:
    /// Rust has converted the admission result directly into ordered transport
    /// follow-ups. A typed slashing transaction remains in the admission value
    /// for the external signing/insertion leaf.
    pub fn ingest_and_admit_pbft_vote(
        &self,
        pbft: &crate::PbftService,
        final_chain: &FinalChain,
        fact: PbftVoteIngressFact,
        context: NetworkPbftVoteIngressContext,
        slashing_submitters: &[crate::SlashingSubmitterIdentity],
    ) -> Result<NetworkPbftVoteAdmissionOutcome> {
        let mut decision = self.lock_api()?.ingest_pbft_vote(fact, context);
        let effect_id = decision.application_effect_id;
        if effect_id == 0 {
            return Ok(NetworkPbftVoteAdmissionOutcome {
                decision,
                admission: None,
            });
        }
        let Some(pending) = self.lock_api()?.take_native_vote_admission(effect_id) else {
            return Err(anyhow!("NETWORK_NATIVE_VOTE_ADMISSION_EFFECT_MISSING"));
        };
        let admission =
            pbft.admit_network_verified_vote(final_chain, &pending.vote_rlp, slashing_submitters)?;
        let add = admission.transaction.outcome.add_outcome.as_ref();
        if !pending.pbft_block_rlp.is_empty()
            && admission.transaction.transition_published
            && add.is_some_and(|outcome| outcome.inserted || outcome.duplicate_vote_hash)
        {
            pbft.publish_proposed_block_effect(pending.pbft_block_rlp.clone())?;
        }
        let _ = self
            .lock_api()?
            .complete_native_vote_admission(pending, &admission);
        decision.application_effect_id = 0;
        Ok(NetworkPbftVoteAdmissionOutcome {
            decision,
            admission: Some(admission),
        })
    }

    /// Atomically preflights one PBFT vote bundle before queueing admissions.
    pub fn ingest_pbft_vote_bundle(
        &self,
        reference: PbftVoteIngressFact,
        votes: Vec<PbftVoteIngressFact>,
        contexts: Vec<NetworkPbftVoteIngressContext>,
    ) -> Result<Vec<NetworkIngressDecision>> {
        Ok(self
            .lock_api()?
            .ingest_pbft_vote_bundle(reference, votes, contexts))
    }

    /// Atomically preflights and sequentially admits one PBFT vote bundle.
    ///
    /// Bundle shape remains all-or-nothing. After preflight, each member is
    /// admitted without holding the network lock. A slashing conflict cancels
    /// remaining queued members; already published members are not rolled back.
    pub fn ingest_and_admit_pbft_vote_bundle(
        &self,
        pbft: &crate::PbftService,
        final_chain: &FinalChain,
        reference: PbftVoteIngressFact,
        votes: Vec<PbftVoteIngressFact>,
        contexts: Vec<NetworkPbftVoteIngressContext>,
        slashing_submitters: &[crate::SlashingSubmitterIdentity],
    ) -> Result<Vec<NetworkPbftVoteAdmissionOutcome>> {
        Self::ingest_and_admit_pbft_vote_bundle_with(
            &self.api,
            reference,
            votes,
            contexts,
            |vote_rlp| pbft.admit_network_verified_vote(final_chain, vote_rlp, slashing_submitters),
        )
    }

    /// Decodes and authoritatively admits one complete canonical PBFT vote packet.
    ///
    /// The operation owns the outer packet shape, canonical vote inspection,
    /// optional proposed-block correlation, ingress planning, admission, and
    /// follow-up queueing. Only the optional peer chain-size observation is
    /// returned for network-owned peer bookkeeping.
    pub fn ingest_pbft_vote_packet(
        &self,
        pbft: &crate::PbftService,
        final_chain: &FinalChain,
        request: NetworkConsensusPacketRequest,
        slashing_submitters: &[crate::SlashingSubmitterIdentity],
    ) -> Result<NetworkPbftVotePacketReport> {
        let decoded = decode_pbft_vote_packet(&request.packet_rlp)
            .context("NETWORK_PBFT_VOTE_PACKET_MALFORMED")?;
        let inspection = inspect_canonical_pbft_vote(&decoded.vote_rlp)
            .context("NETWORK_PBFT_VOTE_PACKET_MALFORMED_VOTE")?;
        ensure!(
            inspection.signature_valid,
            "NETWORK_PBFT_VOTE_PACKET_INVALID_SIGNATURE"
        );
        let fact = pbft_vote_ingress_fact(&inspection);
        let mut context = pbft_vote_packet_context(&request, &inspection, decoded.vote_rlp);
        context.peer_pbft_chain_size = context
            .peer_pbft_chain_size
            .max(decoded.peer_pbft_chain_size.unwrap_or_default());
        if let Some(block_rlp) = decoded.pbft_block_rlp {
            let (link, metadata) = decode_pbft_blocks_bundle_member(&block_rlp)
                .context("NETWORK_PBFT_VOTE_PACKET_INVALID_PROPOSED_BLOCK")?;
            ensure!(
                link.block_hash == inspection.block_hash
                    && link.period == inspection.period
                    && metadata.period == inspection.period,
                "NETWORK_PBFT_VOTE_PACKET_PROPOSED_BLOCK_MISMATCH"
            );
            context.pbft_block_hash = link.block_hash.to_fixed_bytes();
            context.pbft_block_period = link.period;
            context.pbft_block_rlp = block_rlp;
        }
        let outcome =
            self.ingest_and_admit_pbft_vote(pbft, final_chain, fact, context, slashing_submitters)?;
        Ok(NetworkPbftVotePacketReport {
            outcomes: vec![outcome],
            has_peer_pbft_chain_size: decoded.peer_pbft_chain_size.is_some(),
            peer_pbft_chain_size: decoded.peer_pbft_chain_size.unwrap_or_default(),
            egress_payload_bytes: Vec::new(),
        })
    }

    /// Decodes, atomically preflights, and sequentially admits one complete
    /// canonical optimized PBFT votes-bundle packet.
    pub fn ingest_pbft_votes_bundle_packet(
        &self,
        pbft: &crate::PbftService,
        final_chain: &FinalChain,
        request: NetworkConsensusPacketRequest,
        slashing_submitters: &[crate::SlashingSubmitterIdentity],
    ) -> Result<NetworkPbftVotePacketReport> {
        let vote_rlps = decode_pbft_votes_bundle_packet(&request.packet_rlp)
            .context("NETWORK_PBFT_VOTES_BUNDLE_PACKET_MALFORMED")?;
        let inspected = vote_rlps
            .iter()
            .map(|vote_rlp| inspect_canonical_pbft_vote(vote_rlp))
            .collect::<Result<Vec<_>>>()
            .context("NETWORK_PBFT_VOTES_BUNDLE_MEMBER_MALFORMED")?;
        ensure!(
            inspected.iter().all(|vote| vote.signature_valid),
            "NETWORK_PBFT_VOTES_BUNDLE_INVALID_SIGNATURE"
        );
        let facts = inspected
            .iter()
            .map(pbft_vote_ingress_fact)
            .collect::<Vec<_>>();
        let reference = *facts
            .first()
            .ok_or_else(|| anyhow!("NETWORK_PBFT_VOTES_BUNDLE_EMPTY"))?;
        let validate_max_round_step = !matches!(
            reference.vote_type,
            crate::verified_votes::PbftVoteType::Cert | crate::verified_votes::PbftVoteType::Next
        );
        let contexts = inspected
            .iter()
            .zip(vote_rlps.iter().cloned())
            .map(|(inspection, vote_rlp)| {
                let mut context = pbft_vote_packet_context(&request, inspection, vote_rlp);
                context.ingress.validate_max_round_step = validate_max_round_step;
                context
            })
            .collect();
        let outcomes = self.ingest_and_admit_pbft_vote_bundle(
            pbft,
            final_chain,
            reference,
            facts,
            contexts,
            slashing_submitters,
        )?;
        let accepted_votes = outcomes
            .iter()
            .zip(inspected.iter().zip(vote_rlps))
            .filter_map(|(outcome, (inspection, vote_rlp))| {
                outcome
                    .admission
                    .as_ref()
                    .filter(|admission| {
                        admission.transaction.transition_published
                            && admission
                                .transaction
                                .outcome
                                .execution
                                .as_ref()
                                .is_some_and(|execution| {
                                    execution.pipeline_step.progress_plan.intents.iter().any(
                                        |intent| {
                                            matches!(
                                                intent,
                                                PbftVoteProgressIntent::GossipVote { .. }
                                            )
                                        },
                                    )
                                })
                    })
                    .map(|_| PbftVotePayloadRecord {
                        hash: inspection.vote_hash,
                        vote_rlp,
                    })
            })
            .collect::<Vec<_>>();
        let egress_payload_bytes = if accepted_votes.is_empty() {
            Vec::new()
        } else {
            let bundle = build_optimized_pbft_vote_bundle(
                &accepted_votes,
                inspected[0].block_hash,
                inspected[0].period,
                inspected[0].round,
                inspected[0].step,
            )?;
            let mut packet = RlpStream::new_list(1);
            packet.append_raw(&bundle.bundle_rlp, 1);
            packet.out().to_vec()
        };
        Ok(NetworkPbftVotePacketReport {
            outcomes,
            has_peer_pbft_chain_size: false,
            peer_pbft_chain_size: 0,
            egress_payload_bytes,
        })
    }

    /// Runs composed bundle routing with an injected authoritative admission task.
    ///
    /// The injection is internal testability for infrastructure failures. Any
    /// admission error cancels every not-yet-admitted member before it escapes,
    /// so no obsolete application effect can later be acknowledged as success.
    pub(super) fn ingest_and_admit_pbft_vote_bundle_with(
        api: &Arc<Mutex<ConsensusNetworkApi>>,
        reference: PbftVoteIngressFact,
        votes: Vec<PbftVoteIngressFact>,
        contexts: Vec<NetworkPbftVoteIngressContext>,
        mut admit: impl FnMut(&[u8]) -> Result<crate::PbftVoteAdmissionWithSlashingResult>,
    ) -> Result<Vec<NetworkPbftVoteAdmissionOutcome>> {
        let decisions =
            Self::lock_shared_api(api)?.ingest_pbft_vote_bundle(reference, votes, contexts);
        let mut outcomes = Vec::with_capacity(decisions.len());
        let mut follow_up_effect_ids = Vec::new();
        for mut decision in decisions {
            let effect_id = decision.application_effect_id;
            if effect_id == 0 {
                outcomes.push(NetworkPbftVoteAdmissionOutcome {
                    decision,
                    admission: None,
                });
                continue;
            }
            let pending = Self::lock_shared_api(api)?.take_native_vote_admission(effect_id);
            let Some(pending) = pending else {
                decision.application_effect_id = 0;
                outcomes.push(NetworkPbftVoteAdmissionOutcome {
                    decision,
                    admission: None,
                });
                continue;
            };
            let bundle_id = pending.bundle.as_ref().map(|member| member.bundle_id);
            let admission = match admit(&pending.vote_rlp) {
                Ok(admission) => admission,
                Err(error) => {
                    if let Some(bundle_id) = bundle_id {
                        Self::lock_shared_api(api)?.cancel_vote_bundle(bundle_id);
                    }
                    Self::lock_shared_api(api)?.cancel_pending_effects(&follow_up_effect_ids);
                    return Err(error);
                }
            };
            follow_up_effect_ids.extend(
                Self::lock_shared_api(api)?.complete_native_vote_admission(pending, &admission),
            );
            decision.application_effect_id = 0;
            outcomes.push(NetworkPbftVoteAdmissionOutcome {
                decision,
                admission: Some(admission),
            });
        }
        Ok(outcomes)
    }
}
