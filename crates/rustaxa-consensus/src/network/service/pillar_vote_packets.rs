//! Admits canonical pillar vote packets and validates executor reports.

use super::*;

pub(super) const MAX_PILLAR_VOTES_PER_BUNDLE_PACKET: usize = 250;

const ERROR_PILLAR_VOTE_INGRESS_MALFORMED_RLP: &str = "PILLAR_VOTE_INGRESS_MALFORMED_RLP";

const ERROR_PILLAR_VOTE_INGRESS_INVALID_CONTEXT: &str = "PILLAR_VOTE_INGRESS_INVALID_CONTEXT";

pub(super) const NETWORK_INGRESS_STATUS_PILLAR_VOTE_INVALID_RLP: u8 = 4;

pub(super) const NETWORK_INGRESS_STATUS_PILLAR_VOTE_INVALID_CONTEXT: u8 = 5;

/// Scalar context for authoritative pillar-vote ingress through the network API.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkPillarVoteIngressContext {
    /// Tarcap version/lane that owns any effects emitted for these votes.
    pub transport_lane: u32,
    /// Sending peer id.
    pub peer_id: [u8; 64],
    /// Optional network-owned source payload id for effect correlation.
    pub source_payload_id: u64,
}

/// Composed native result for one pillar vote arriving from tarcap.
///
/// Routing and authoritative pillar admission complete before this value is
/// returned. `admission` is absent only when packet preflight rejected the
/// member. The terminal result retains exact acceptance, duplication,
/// conflict, status, and hash facts after the private application effect id is
/// consumed; transport follow-ups have already been queued by the same root
/// operation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkPillarVoteAdmissionOutcome {
    /// Packet-family routing decision with no outstanding application effect.
    pub decision: NetworkIngressDecision,
    /// Native pillar admission result when the member reached the PBFT task.
    pub admission: Option<PillarVoteSingleAdmissionWithFinalChainPlan>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct PendingPillarVoteAdmissionContext {
    pub(super) transport_lane: u32,
    pub(super) peer_id: [u8; 64],
    pub(super) vote_hash: [u8; 32],
    pub(super) vote_rlp: Vec<u8>,
    pub(super) period: u64,
    pub(super) source_payload_id: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct PillarVoteNetworkChunk {
    pub(super) vote_hashes: Vec<[u8; 32]>,
    pub(super) payload_bytes: Vec<u8>,
}

pub(super) fn decode_single_wrapped_packet(packet_rlp: &[u8]) -> Result<Vec<u8>> {
    let packet = Rlp::new(packet_rlp);
    ensure!(packet.item_count()? == 1);
    Ok(packet.at(0)?.as_raw().to_vec())
}

fn pillar_vote_packet_context<P>(
    request: &NetworkConsensusPacketRequest<P>,
) -> NetworkPillarVoteIngressContext {
    NetworkPillarVoteIngressContext {
        transport_lane: request.transport_lane,
        peer_id: request.peer_id,
        source_payload_id: request.source_payload_id,
    }
}

impl ConsensusNetworkService {
    /// Atomically preflights one pillar-vote bundle before queueing admissions.
    pub fn ingest_pillar_vote_bundle(
        &self,
        context: NetworkPillarVoteIngressContext,
        votes: Vec<Vec<u8>>,
    ) -> Result<Vec<NetworkIngressDecision>> {
        Ok(self.lock_api()?.ingest_pillar_vote_bundle(context, votes))
    }

    /// Atomically preflights and sequentially admits one pillar-vote packet.
    ///
    /// The network owner removes each private admission effect before calling
    /// the root-owned pillar/FinalChain task, so canonical vote bytes never
    /// cross CXX merely to re-enter Rust. Native admission runs without the
    /// network lock. Accepted votes then queue only physical peer-known and
    /// gossip leaves; rejected or duplicate votes queue no transport work.
    pub fn ingest_and_admit_pillar_vote_bundle(
        &self,
        pbft: &crate::PbftService,
        final_chain: &FinalChain,
        context: NetworkPillarVoteIngressContext,
        votes: Vec<Vec<u8>>,
    ) -> Result<Vec<NetworkPillarVoteAdmissionOutcome>> {
        let (first_pillar_block_period, pillar_blocks_interval) = {
            let api = self.lock_api()?;
            let first = if api.ficus_activation_period == 0 {
                api.pillar_blocks_interval
            } else {
                api.ficus_activation_period
            };
            (first, api.pillar_blocks_interval)
        };
        let admission_context = PillarVoteSingleAdmissionContext {
            first_pillar_block_period,
            pillar_blocks_interval,
        };
        Self::ingest_and_admit_pillar_vote_bundle_with(&self.api, context, votes, |vote_rlp| {
            pbft.apply_single_pillar_vote_with_final_chain(
                final_chain,
                vote_rlp.to_vec(),
                admission_context,
                false,
            )
        })
    }

    /// Decodes and admits one complete canonical pillar-vote packet.
    /// The report carries the original packet bytes when admission accepts the vote.
    pub fn ingest_pillar_vote_packet(
        &self,
        pbft: &crate::PbftService,
        final_chain: &FinalChain,
        request: NetworkConsensusPacketRequest<impl AsRef<[u8]>>,
    ) -> Result<NetworkVotePacketReport> {
        let packet_rlp = request.packet_rlp.as_ref();
        let vote_rlp = decode_single_wrapped_packet(packet_rlp)
            .context("NETWORK_PILLAR_VOTE_PACKET_MALFORMED")?;
        let outcomes = self.ingest_and_admit_pillar_vote_bundle(
            pbft,
            final_chain,
            pillar_vote_packet_context(&request),
            vec![vote_rlp],
        )?;
        let mut report = NetworkVotePacketReport::from_pillar(outcomes);
        if report.accepted_count != 0 {
            report.egress_payload_bytes = packet_rlp.to_vec();
        }
        Ok(report)
    }

    /// Decodes and admits one complete canonical optimized pillar-votes bundle packet.
    pub fn ingest_pillar_votes_bundle_packet(
        &self,
        pbft: &crate::PbftService,
        final_chain: &FinalChain,
        request: NetworkConsensusPacketRequest<impl AsRef<[u8]>>,
    ) -> Result<NetworkVotePacketReport> {
        let bundle_rlp = decode_single_wrapped_packet(request.packet_rlp.as_ref())
            .context("NETWORK_PILLAR_VOTES_BUNDLE_PACKET_MALFORMED")?;
        let votes = decode_optimized_pillar_votes_bundle_rlp(&bundle_rlp)
            .context("NETWORK_PILLAR_VOTES_BUNDLE_PACKET_MALFORMED")?
            .into_iter()
            .map(|vote| vote.encode_rlp())
            .collect::<Vec<_>>();
        let outcomes = self.ingest_and_admit_pillar_vote_bundle(
            pbft,
            final_chain,
            pillar_vote_packet_context(&request),
            votes,
        )?;
        Ok(NetworkVotePacketReport::from_pillar(outcomes))
    }

    /// Runs pillar bundle routing with an injected authoritative admission task.
    ///
    /// The injection exists for infrastructure-failure coverage. On any
    /// failure, every not-yet-admitted member is removed from both the effect
    /// queue and its private context registry before the error escapes.
    pub(super) fn ingest_and_admit_pillar_vote_bundle_with(
        api: &Arc<Mutex<ConsensusNetworkApi>>,
        context: NetworkPillarVoteIngressContext,
        votes: Vec<Vec<u8>>,
        mut admit: impl FnMut(&[u8]) -> Result<PillarVoteSingleAdmissionWithFinalChainPlan>,
    ) -> Result<Vec<NetworkPillarVoteAdmissionOutcome>> {
        let decisions = Self::lock_shared_api(api)?.ingest_pillar_vote_bundle(context, votes);
        let effect_ids = decisions
            .iter()
            .map(|decision| decision.application_effect_id)
            .collect::<Vec<_>>();
        let mut admitted = Vec::with_capacity(decisions.len());
        let mut follow_up_effect_ids = Vec::new();
        for (index, mut decision) in decisions.into_iter().enumerate() {
            let effect_id = decision.application_effect_id;
            if effect_id == 0 {
                admitted.push(NetworkPillarVoteAdmissionOutcome {
                    decision,
                    admission: None,
                });
                continue;
            }
            let pending = Self::lock_shared_api(api)?.take_native_pillar_vote_admission(effect_id);
            let Some(pending) = pending else {
                Self::lock_shared_api(api)?.cancel_pillar_vote_admissions(&effect_ids[index + 1..]);
                Self::lock_shared_api(api)?.cancel_effects(&follow_up_effect_ids);
                return Err(anyhow!(
                    "NETWORK_NATIVE_PILLAR_VOTE_ADMISSION_EFFECT_MISSING"
                ));
            };
            let result = match admit(&pending.vote_rlp) {
                Ok(result) => result,
                Err(error) => {
                    let mut api = Self::lock_shared_api(api)?;
                    api.cancel_pillar_vote_admissions(&effect_ids[index + 1..]);
                    api.cancel_effects(&follow_up_effect_ids);
                    return Err(error);
                }
            };
            follow_up_effect_ids.extend(
                Self::lock_shared_api(api)?.complete_native_pillar_vote_admission(pending, &result),
            );
            decision.application_effect_id = 0;
            admitted.push(NetworkPillarVoteAdmissionOutcome {
                decision,
                admission: Some(result),
            });
        }
        Ok(admitted)
    }
}

impl ConsensusNetworkApi {
    /// Routes one pillar-vote ingress decision and queues one admission effect.
    ///
    /// The canonical RLP input is decoded and checked for signature validity and
    /// activation-period eligibility. A valid vote returns an exact application
    /// effect id; malformed or ineligible votes return a typed rejection and
    /// queue nothing. State-dependent relevance and duplication stay inside the
    /// later atomic PBFT-service admission leaf.
    pub fn ingest_pillar_vote(
        &mut self,
        context: NetworkPillarVoteIngressContext,
        vote_rlp: Vec<u8>,
    ) -> NetworkIngressDecision {
        let vote_inspection = match inspect_pillar_vote_from_rlp(&vote_rlp) {
            Ok(inspection) => inspection,
            Err(_) => {
                return NetworkIngressDecision {
                    payload_id: context.source_payload_id,
                    payload_accepted: context.source_payload_id != 0,
                    routed: true,
                    status: NETWORK_INGRESS_STATUS_PILLAR_VOTE_INVALID_RLP,
                    error_code: ERROR_PILLAR_VOTE_INGRESS_MALFORMED_RLP.to_owned(),
                    queued_effect_count: 0,
                    application_effect_id: 0,
                };
            }
        };

        if !vote_inspection.signature_valid || vote_inspection.period < self.ficus_activation_period
        {
            return NetworkIngressDecision {
                payload_id: context.source_payload_id,
                payload_accepted: context.source_payload_id != 0,
                routed: true,
                status: NETWORK_INGRESS_STATUS_PILLAR_VOTE_INVALID_CONTEXT,
                error_code: ERROR_PILLAR_VOTE_INGRESS_INVALID_CONTEXT.to_owned(),
                queued_effect_count: 0,
                application_effect_id: 0,
            };
        }

        let source_payload_id = context.source_payload_id;
        let before_effects = self.pending_effects.len();
        let application_effect_id = self.enqueue_pillar_vote_admission_effect(
            context,
            vote_inspection.vote_hash.to_fixed_bytes(),
            vote_inspection.period,
            vote_rlp,
        );
        NetworkIngressDecision {
            payload_id: source_payload_id,
            payload_accepted: source_payload_id != 0,
            routed: true,
            status: NETWORK_INGRESS_STATUS_ACCEPTED,
            error_code: ERROR_NONE.to_owned(),
            queued_effect_count: self.pending_effects.len().saturating_sub(before_effects) as u32,
            application_effect_id,
        }
    }

    /// Routes one complete pillar-vote packet as an atomic preflight unit.
    ///
    /// Inputs share one transport/source context and retain packet order. Empty
    /// input returns no decisions. Oversized, malformed, invalid-signature,
    /// pre-activation, or duplicate-hash input returns one rejection per member
    /// without queueing any effect. Otherwise one exact-id admission decision is
    /// returned per member in input order; state-dependent admission remains an
    /// executor result and cannot release follow-ups before acknowledgement.
    pub fn ingest_pillar_vote_bundle(
        &mut self,
        context: NetworkPillarVoteIngressContext,
        votes: Vec<Vec<u8>>,
    ) -> Vec<NetworkIngressDecision> {
        if votes.is_empty() {
            return Vec::new();
        }
        if votes.len() > MAX_PILLAR_VOTES_PER_BUNDLE_PACKET {
            let payload_id = context.source_payload_id;
            let payload_accepted = payload_id != 0;
            return votes
                .into_iter()
                .map(|_| NetworkIngressDecision {
                    payload_id,
                    payload_accepted,
                    routed: true,
                    status: NETWORK_INGRESS_STATUS_PILLAR_VOTE_INVALID_CONTEXT,
                    error_code: ERROR_PILLAR_VOTE_INGRESS_INVALID_CONTEXT.to_owned(),
                    queued_effect_count: 0,
                    application_effect_id: 0,
                })
                .collect();
        }

        let inspections = votes
            .iter()
            .map(|vote_rlp| inspect_pillar_vote_from_rlp(vote_rlp))
            .collect::<anyhow::Result<Vec<_>>>();
        let inspections = match inspections {
            Ok(inspections) => inspections,
            Err(_) => {
                return pillar_vote_bundle_rejection(
                    &context,
                    votes.len(),
                    NETWORK_INGRESS_STATUS_PILLAR_VOTE_INVALID_RLP,
                    ERROR_PILLAR_VOTE_INGRESS_MALFORMED_RLP,
                    0,
                );
            }
        };
        let mut seen = HashSet::with_capacity(inspections.len());
        if let Some(preactivation) = inspections
            .iter()
            .find(|inspection| inspection.period < self.ficus_activation_period)
        {
            let object_hash = preactivation.vote_hash.to_fixed_bytes();
            let report_id = self.enqueue_effect(NetworkEffect {
                effect_id: 0,
                source_payload_id: context.source_payload_id,
                transport_lane: context.transport_lane,
                kind: NETWORK_EFFECT_KIND_REPORT_PEER,
                peer_id: context.peer_id,
                packet_kind: NETWORK_PACKET_KIND_PILLAR_VOTE,
                payload_bytes: Vec::new(),
                object_kind: NETWORK_OBJECT_KIND_PILLAR_VOTE,
                object_hash,
                sync_kind: 0,
                sync_start: 0,
                reason_code: NETWORK_REASON_PREACTIVATION_PILLAR_VOTE,
                dependency_id: 0,
                period: preactivation.period,
                round: 0,
            });
            self.enqueue_effect(NetworkEffect {
                effect_id: 0,
                source_payload_id: context.source_payload_id,
                transport_lane: context.transport_lane,
                kind: NETWORK_EFFECT_KIND_DISCONNECT_PEER,
                peer_id: context.peer_id,
                packet_kind: NETWORK_PACKET_KIND_PILLAR_VOTE,
                payload_bytes: Vec::new(),
                object_kind: NETWORK_OBJECT_KIND_PILLAR_VOTE,
                object_hash,
                sync_kind: 0,
                sync_start: 0,
                reason_code: NETWORK_REASON_PREACTIVATION_PILLAR_VOTE,
                dependency_id: report_id,
                period: preactivation.period,
                round: 0,
            });
            return pillar_vote_bundle_rejection(
                &context,
                votes.len(),
                NETWORK_INGRESS_STATUS_PILLAR_VOTE_INVALID_CONTEXT,
                ERROR_PILLAR_VOTE_INGRESS_INVALID_CONTEXT,
                2,
            );
        }
        if inspections.iter().any(|inspection| {
            !inspection.signature_valid || !seen.insert(inspection.vote_hash.to_fixed_bytes())
        }) {
            return pillar_vote_bundle_rejection(
                &context,
                votes.len(),
                NETWORK_INGRESS_STATUS_PILLAR_VOTE_INVALID_CONTEXT,
                ERROR_PILLAR_VOTE_INGRESS_INVALID_CONTEXT,
                0,
            );
        }

        votes
            .into_iter()
            .map(|vote_rlp| self.ingest_pillar_vote(context.clone(), vote_rlp))
            .collect()
    }
}
