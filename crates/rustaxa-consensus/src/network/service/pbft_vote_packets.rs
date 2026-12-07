//! Decodes canonical PBFT vote packet facts and admits votes in protocol order.

use super::*;

mod ingress_context;
use super::pbft_vote_codec::decode_pbft_vote_packet_borrowed;
use ingress_context::{pbft_vote_ingress_fact, pbft_vote_packet_context};
use rustaxa_pbft_voting::validation::InspectedPbftVoteInput;

#[cfg(feature = "packet_pipeline_bench")]
pub(super) mod attribution;
#[cfg(feature = "packet_pipeline_bench")]
pub(crate) use attribution::{VoteStage, measure};

macro_rules! measure_pbft_vote_stage {
    ($stage:ident, $operation:expr) => {{
        #[cfg(feature = "packet_pipeline_bench")]
        {
            use $crate::network::service::{VoteStage, measure};
            measure(VoteStage::$stage, || $operation)
        }
        #[cfg(not(feature = "packet_pipeline_bench"))]
        {
            $operation
        }
    }};
}

pub(crate) use measure_pbft_vote_stage;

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
/// `packet_rlp` holds owned or borrowed bytes for the complete tarcap packet,
/// including its outer family wrapper. Rust decodes the votes, any proposed
/// block, and optimized bundle members, and recovers each voter. Network-owned
/// timer reservations are booleans because the scheduler owns their clocks.
/// The remaining fields are immutable consensus-window facts.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkConsensusPacketRequest<P = Vec<u8>> {
    pub transport_lane: u32,
    pub peer_id: [u8; 64],
    pub peer_pbft_chain_size: u64,
    pub source_payload_id: u64,
    pub packet_rlp: P,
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
        self.ingest_and_admit_pbft_vote_with(pbft, fact, context, |vote_rlp| {
            pbft.admit_network_verified_vote(final_chain, vote_rlp, slashing_submitters)
        })
    }

    fn ingest_and_admit_pbft_vote_with(
        &self,
        pbft: &crate::PbftService,
        fact: PbftVoteIngressFact,
        context: NetworkPbftVoteIngressContext,
        admit: impl FnOnce(&[u8]) -> Result<crate::PbftVoteAdmissionWithSlashingResult>,
    ) -> Result<NetworkPbftVoteAdmissionOutcome> {
        let mut decision =
            measure_pbft_vote_stage!(RouteIngress, self.ingest_pbft_vote(fact, context))?;
        let effect_id = decision.application_effect_id;
        if effect_id == 0 {
            return Ok(NetworkPbftVoteAdmissionOutcome {
                decision,
                admission: None,
            });
        }
        let Some(pending) = measure_pbft_vote_stage!(
            TakeAdmission,
            self.lock_api()
                .map(|mut api| api.take_native_vote_admission(effect_id))
        )?
        else {
            return Err(anyhow!("NETWORK_NATIVE_VOTE_ADMISSION_EFFECT_MISSING"));
        };
        let admission = admit(&pending.vote_rlp)?;
        let add = admission.transaction.outcome.add_outcome.as_ref();
        if !pending.pbft_block_rlp.is_empty()
            && admission.transaction.transition_published
            && add.is_some_and(|outcome| outcome.inserted || outcome.duplicate_vote_hash)
        {
            measure_pbft_vote_stage!(
                PublishSidecar,
                pbft.publish_proposed_block_effect(pending.pbft_block_rlp.clone())
            )?;
        }
        let _ = measure_pbft_vote_stage!(
            QueueFollowUps,
            self.lock_api()
                .map(|mut api| api.complete_native_vote_admission(pending, &admission))
        )?;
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
    /// follow-up queueing. The report carries the optional peer chain size and
    /// the original packet bytes when admission accepts the vote.
    pub fn ingest_pbft_vote_packet(
        &self,
        pbft: &crate::PbftService,
        final_chain: &FinalChain,
        request: NetworkConsensusPacketRequest<impl AsRef<[u8]>>,
        slashing_submitters: &[crate::SlashingSubmitterIdentity],
    ) -> Result<NetworkVotePacketReport> {
        self.ingest_pbft_vote_packet_observed(pbft, final_chain, request, slashing_submitters, None)
    }

    pub(crate) fn ingest_pbft_vote_packet_observed(
        &self,
        pbft: &crate::PbftService,
        final_chain: &FinalChain,
        request: NetworkConsensusPacketRequest<impl AsRef<[u8]>>,
        slashing_submitters: &[crate::SlashingSubmitterIdentity],
        observe: Option<&mut dyn FnMut(u64, [u8; 32])>,
    ) -> Result<NetworkVotePacketReport> {
        #[cfg(feature = "packet_pipeline_bench")]
        let _attribution = attribution::PacketAttribution::begin();
        let packet_rlp = request.packet_rlp.as_ref();
        let decoded =
            measure_pbft_vote_stage!(DecodePacket, decode_pbft_vote_packet_borrowed(packet_rlp))
                .context("NETWORK_PBFT_VOTE_PACKET_MALFORMED")?;
        let input = measure_pbft_vote_stage!(
            InspectIngress,
            InspectedPbftVoteInput::from_rlp(decoded.vote_rlp)
        );
        let Some(inspection) = input
            .inspection()
            .filter(|inspection| inspection.signature_valid)
        else {
            return Err(anyhow!("NETWORK_PBFT_VOTE_PACKET_INVALID_SIGNATURE"));
        };
        if let Some(observe) = observe {
            observe(inspection.period, inspection.block_hash.0);
        }
        let fact = pbft_vote_ingress_fact(inspection);
        let mut context = pbft_vote_packet_context(&request, inspection, input.vote_rlp().to_vec());
        context.peer_pbft_chain_size = context
            .peer_pbft_chain_size
            .max(decoded.peer_pbft_chain_size.unwrap_or_default());
        if let Some(block_rlp) = decoded.pbft_block_rlp {
            let (link, metadata) = measure_pbft_vote_stage!(
                DecodeSidecar,
                decode_pbft_blocks_bundle_member(&block_rlp)
            )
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
        let outcome = self.ingest_and_admit_pbft_vote_with(pbft, fact, context, |vote_rlp| {
            ensure!(
                vote_rlp == input.vote_rlp(),
                "NETWORK_NATIVE_VOTE_ADMISSION_BYTES_MISMATCH"
            );
            pbft.admit_network_inspected_vote(final_chain, &input, slashing_submitters)
        })?;
        Ok(measure_pbft_vote_stage!(BuildReport, {
            let mut report = NetworkVotePacketReport::from_pbft(
                [outcome],
                decoded.peer_pbft_chain_size,
                Vec::new(),
            );
            if report.accepted_count != 0 {
                report.egress_payload_bytes = packet_rlp.to_vec();
            }
            report
        }))
    }

    /// Decodes, atomically preflights, and sequentially admits one complete
    /// canonical optimized PBFT votes-bundle packet.
    pub fn ingest_pbft_votes_bundle_packet(
        &self,
        pbft: &crate::PbftService,
        final_chain: &FinalChain,
        request: NetworkConsensusPacketRequest<impl AsRef<[u8]>>,
        slashing_submitters: &[crate::SlashingSubmitterIdentity],
    ) -> Result<NetworkVotePacketReport> {
        self.ingest_pbft_votes_bundle_packet_observed(
            pbft,
            final_chain,
            request,
            slashing_submitters,
            None,
        )
    }

    pub(crate) fn ingest_pbft_votes_bundle_packet_observed(
        &self,
        pbft: &crate::PbftService,
        final_chain: &FinalChain,
        request: NetworkConsensusPacketRequest<impl AsRef<[u8]>>,
        slashing_submitters: &[crate::SlashingSubmitterIdentity],
        observe: Option<&mut dyn FnMut(u64, [u8; 32])>,
    ) -> Result<NetworkVotePacketReport> {
        let vote_rlps = decode_pbft_votes_bundle_packet(request.packet_rlp.as_ref())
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
        if let (Some(observe), Some(vote)) = (observe, inspected.first()) {
            observe(vote.period, vote.block_hash.0);
        }
        let facts = inspected
            .iter()
            .map(pbft_vote_ingress_fact)
            .collect::<Vec<_>>();
        let reference = *facts
            .first()
            .ok_or_else(|| anyhow!("NETWORK_PBFT_VOTES_BUNDLE_EMPTY"))?;
        let validate_max_round_step = !matches!(
            reference.vote_type,
            rustaxa_pbft_voting::PbftVoteType::Cert | rustaxa_pbft_voting::PbftVoteType::Next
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
                    .filter(|admission| admission.transport_facts().gossip_vote)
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
        Ok(NetworkVotePacketReport::from_pbft(
            outcomes,
            None,
            egress_payload_bytes,
        ))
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
