//! Track one proposal send through preparation, lane selection, drain and acknowledgement.
//! The thread-local lease ties the transport callbacks to the issuing application.

use super::*;
use crate::consensus_application_runtime::{
    ConsensusEffectId, ConsensusTransportPort, ConsensusTransportReport, GossipDagBlockRequest,
    GossipPillarVoteRequest, GossipVoteBundleRequest, GossipVoteRequest,
};
use std::cell::RefCell;

#[derive(Clone)]
pub(crate) enum ProposalEgressPacket {
    Dag(GossipDagBlockRequest),
    Vote(
        GossipVoteRequest,
        Option<crate::pbft_service::VoteHandoffSource>,
    ),
    VoteBundle(GossipVoteBundleRequest),
    Pillar(GossipPillarVoteRequest),
}

impl ProposalEgressPacket {
    pub(crate) fn effect_id(&self) -> ConsensusEffectId {
        match self {
            Self::Dag(request) => request.effect_id,
            Self::Vote(request, _) => request.effect_id,
            Self::VoteBundle(request) => request.effect_id,
            Self::Pillar(request) => request.effect_id,
        }
    }

    pub(crate) fn send(
        &self,
        transport: &impl ConsensusTransportPort,
        pbft: &crate::pbft_service::PbftService,
    ) -> Result<ConsensusTransportReport> {
        match self {
            Self::Dag(request) => transport.gossip_dag_block(request),
            Self::Vote(request, source) => {
                let report = transport.gossip_vote(request);
                if let Some(source) = source {
                    let accepted = report.as_ref().is_ok_and(|report| {
                        report.succeeded && report.effect_id == request.effect_id
                    });
                    pbft.record_vote_handoff(*source, accepted);
                }
                report
            }
            Self::VoteBundle(request) => transport.gossip_vote_bundle(request),
            Self::Pillar(request) => transport.gossip_pillar_vote(request),
        }
    }

    fn matches(&self, request: &NetworkEgressPrepareRequest) -> bool {
        if request.source_payload_id != self.effect_id().sequence
            || request.source_peer_id != [0; 64]
        {
            return false;
        }
        match self {
            Self::Dag(dag) => {
                request.family == NETWORK_EGRESS_FAMILY_DAG_BLOCK
                    && !request.rebroadcast
                    && request.object_hash == dag.block_hash
                    && request.payload_bytes == dag.block_rlp
                    && request.related_payload_bytes.is_empty()
            }
            Self::Vote(vote, _) => {
                request.family == NETWORK_EGRESS_FAMILY_PBFT_VOTE
                    && request.object_hash == [0; 32]
                    && request.rebroadcast == vote.rebroadcast
                    && request.payload_bytes == vote.vote_rlp
                    && request.related_payload_bytes == vote.proposed_block_rlp
            }
            Self::VoteBundle(bundle) => {
                request.family == NETWORK_EGRESS_FAMILY_PBFT_VOTES_BUNDLE
                    && request.object_hash == [0; 32]
                    && request.rebroadcast == bundle.rebroadcast
                    && request.payload_bytes == bundle.votes_bundle_rlp
                    && request.related_payload_bytes.is_empty()
            }
            Self::Pillar(vote) => {
                request.family == crate::network_api::NETWORK_EGRESS_FAMILY_PILLAR_VOTE
                    && request.object_hash == [0; 32]
                    && request.rebroadcast == vote.rebroadcast
                    && request.payload_bytes == vote.pillar_vote_rlp
                    && request.related_payload_bytes.is_empty()
            }
        }
    }
}

pub(crate) struct ProposalEgressBatch {
    generation: u64,
    packets: std::vec::IntoIter<ProposalEgressPacket>,
    admission_owner: Option<Arc<()>>,
}

pub(crate) enum NextProposalEgress<'a> {
    Exhausted,
    Stale,
    Send(ProposalEgressPacket, ProposalEgressGuard<'a>),
}

impl ProposalEgressBatch {
    pub(crate) fn from_generation(generation: u64, packets: Vec<ProposalEgressPacket>) -> Self {
        Self {
            generation,
            packets: packets.into_iter(),
            admission_owner: None,
        }
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn next<'a>(
        &mut self,
        source: &'a ApplicationScopeSource,
        generation: u64,
    ) -> Result<NextProposalEgress<'a>> {
        let Some(packet) = self.packets.next() else {
            return Ok(NextProposalEgress::Exhausted);
        };
        let guard = if let Some(owner) = &self.admission_owner {
            ensure!(
                Arc::ptr_eq(owner, &source.identity),
                "PRODUCTION_VOTE_EGRESS_FOREIGN_OWNER"
            );
            let action = source.read()?;
            source.open_proposal_egress(action.generation, packet.clone())?
        } else {
            let Some(guard) = source.begin_proposal_egress(generation, packet.clone())? else {
                return Ok(NextProposalEgress::Stale);
            };
            guard
        };
        Ok(NextProposalEgress::Send(packet, guard))
    }
}

impl ApplicationOperationScope<'_> {
    // The scheduler binds these bytes under the same scope that admitted the votes.
    pub(crate) fn bind_admitted_vote_egress(
        &self,
        packets: Vec<ProposalEgressPacket>,
    ) -> Result<ProposalEgressBatch> {
        use crate::pbft_service::VoteHandoffSource::{New, Retained};
        let Self::Mutation(source, operation) = self else {
            bail!("PRODUCTION_VOTE_EGRESS_MUTATION_REQUIRED");
        };
        ensure!(
            packets.iter().all(|packet| matches!(
                packet,
                ProposalEgressPacket::Vote(_, Some(New | Retained))
                    | ProposalEgressPacket::VoteBundle(_)
            )),
            "PRODUCTION_VOTE_EGRESS_UNEXPECTED_PACKET"
        );
        Ok(ProposalEgressBatch {
            generation: operation.generation(),
            packets: packets.into_iter(),
            admission_owner: Some(Arc::clone(&source.identity)),
        })
    }
}

struct ProposalEgressLease {
    issuer: Arc<()>,
    packet: ProposalEgressPacket,
    generation: u64,
    pending: Option<(u64, u32)>,
    planned_lanes: Vec<u32>,
    completed_lanes: usize,
    drained: Vec<u64>,
    started: bool,
}

pub(crate) struct ProposalEgressCompletion {
    pub(crate) generation: u64,
    pub(crate) pending: Option<u64>,
    pub(crate) abandoned_lane: Option<u32>,
    pub(crate) complete: bool,
    pub(crate) started: bool,
}

thread_local! {
    static LEASE: RefCell<Option<ProposalEgressLease>> = const { RefCell::new(None) };
}

pub(crate) struct ProposalEgressGuard<'a> {
    source: &'a ApplicationScopeSource,
    //  Keep the guard on the thread that holds the lease so Drop clears the same slot.
    _thread_local: std::marker::PhantomData<std::rc::Rc<()>>,
}

impl Drop for ProposalEgressGuard<'_> {
    fn drop(&mut self) {
        LEASE.with_borrow_mut(|slot| {
            if slot
                .as_ref()
                .is_some_and(|lease| Arc::ptr_eq(&lease.issuer, &self.source.identity))
            {
                *slot = None;
            }
        });
    }
}

impl ProposalEgressGuard<'_> {
    pub(crate) fn finish(self) -> Result<ProposalEgressCompletion> {
        self.source.with_proposal_lease(|lease| {
            Ok(ProposalEgressCompletion {
                generation: lease.generation,
                pending: lease.pending.map(|(token, _)| token),
                abandoned_lane: (lease.completed_lanes != lease.planned_lanes.len())
                    .then(|| lease.planned_lanes.last().copied())
                    .flatten(),
                complete: lease.pending.is_none()
                    && lease.completed_lanes != 0
                    && lease.completed_lanes == lease.planned_lanes.len()
                    && lease.drained.is_empty(),
                started: lease.started,
            })
        })
    }
}

pub(super) fn requires_proposal_egress_lease(request: &NetworkEgressPrepareRequest) -> bool {
    request.source_peer_id == [0; 64]
        && matches!(
            request.family,
            NETWORK_EGRESS_FAMILY_PBFT_VOTE
                | NETWORK_EGRESS_FAMILY_PBFT_VOTES_BUNDLE
                | NETWORK_EGRESS_FAMILY_DAG_BLOCK
                | crate::network_api::NETWORK_EGRESS_FAMILY_PILLAR_VOTE
        )
}

impl ApplicationScopeSource {
    pub(crate) fn begin_proposal_egress(
        &self,
        generation: u64,
        packet: ProposalEgressPacket,
    ) -> Result<Option<ProposalEgressGuard<'_>>> {
        let action = self.read()?;
        if action.generation != generation {
            return Ok(None);
        }
        self.open_proposal_egress(generation, packet).map(Some)
    }

    fn open_proposal_egress(
        &self,
        generation: u64,
        packet: ProposalEgressPacket,
    ) -> Result<ProposalEgressGuard<'_>> {
        LEASE.with_borrow_mut(|slot| {
            ensure!(slot.is_none(), "PRODUCTION_PROPOSAL_EGRESS_ALREADY_ACTIVE");
            *slot = Some(ProposalEgressLease {
                issuer: Arc::clone(&self.identity),
                packet,
                generation,
                pending: None,
                planned_lanes: Vec::new(),
                completed_lanes: 0,
                drained: Vec::new(),
                started: false,
            });
            Ok(ProposalEgressGuard {
                source: self,
                _thread_local: std::marker::PhantomData,
            })
        })
    }

    fn with_proposal_lease<T>(
        &self,
        operation: impl FnOnce(&mut ProposalEgressLease) -> Result<T>,
    ) -> Result<T> {
        LEASE.with_borrow_mut(|slot| {
            let lease = slot
                .as_mut()
                .filter(|lease| Arc::ptr_eq(&lease.issuer, &self.identity))
                .context("PRODUCTION_PROPOSAL_EGRESS_AUTHORITY_REQUIRED")?;
            operation(lease)
        })
    }

    pub(super) fn authorize_proposal_egress_preparation(
        &self,
        request: &NetworkEgressPrepareRequest,
    ) -> Result<()> {
        self.with_proposal_lease(|lease| {
            lease.started = true;
            // Admission bound the persisted bytes to this lease. Network steps
            // may run after unrelated storage writes while the socket is busy.
            ensure!(
                lease.packet.matches(request)
                    && lease.pending.is_none()
                    && lease.drained.is_empty()
                    && lease.planned_lanes.len() == lease.completed_lanes
                    && lease.planned_lanes.len() < 16
                    && !lease.planned_lanes.contains(&request.transport_lane),
                "PRODUCTION_PROPOSAL_EGRESS_PREPARATION_MISMATCH"
            );
            Ok(())
        })
    }

    pub(super) fn note_proposal_egress_preparation(&self, token: u64, lane: u32) -> Result<()> {
        self.with_proposal_lease(|lease| {
            lease.pending = Some((token, lane));
            Ok(())
        })
    }

    pub(super) fn authorize_proposal_egress_plan(&self, token: u64) -> Result<()> {
        self.with_proposal_lease(|lease| {
            ensure!(
                lease.pending.is_some_and(|(pending, _)| pending == token),
                "PRODUCTION_PROPOSAL_EGRESS_PLAN_MISMATCH"
            );
            Ok(())
        })
    }

    pub(super) fn note_proposal_egress_plan(&self) -> Result<()> {
        self.with_proposal_lease(|lease| {
            let (_, lane) = lease
                .pending
                .take()
                .context("PRODUCTION_PROPOSAL_EGRESS_TOKEN_MISSING")?;
            lease.planned_lanes.push(lane);
            Ok(())
        })
    }

    pub(super) fn note_proposal_egress_drain(
        &self,
        generation: u64,
        lane: u32,
        payload: u64,
        source_scoped: bool,
        batch: &NetworkEffectBatch,
    ) {
        LEASE.with_borrow_mut(|slot| {
            if let Some(lease) = slot.as_mut().filter(|lease| {
                Arc::ptr_eq(&lease.issuer, &self.identity)
                    && source_scoped
                    && lease.planned_lanes.last() == Some(&lane)
                    && lease.planned_lanes.len() == lease.completed_lanes + 1
                    && lease.packet.effect_id().sequence == payload
                    && lease.drained.is_empty()
                    && batch.status == 0
                    && batch.effects.iter().all(|effect| {
                        effect.transport_lane == lane && effect.source_payload_id == payload
                    })
            }) {
                lease.generation = generation;
                lease
                    .drained
                    .extend(batch.effects.iter().map(|effect| effect.effect_id));
                if batch.effects.is_empty() && !batch.more_available {
                    lease.completed_lanes += 1;
                }
            }
        });
    }

    pub(super) fn authorize_proposal_egress_drain(
        &self,
        lane: u32,
        payload: u64,
        source_scoped: bool,
    ) -> Option<bool> {
        LEASE.with_borrow_mut(|slot| {
            let lease = slot.as_mut().filter(|lease| {
                Arc::ptr_eq(&lease.issuer, &self.identity)
                    && source_scoped
                    && lease.packet.effect_id().sequence == payload
                    && lease.planned_lanes.last() == Some(&lane)
            })?;
            Some(
                lease.pending.is_none()
                    && lease.completed_lanes + 1 == lease.planned_lanes.len()
                    && lease.drained.is_empty(),
            )
        })
    }

    pub(super) fn note_proposal_egress_acknowledgement(&self, ids: &[u64], ack: &NetworkEffectAck) {
        LEASE.with_borrow_mut(|slot| {
            if let Some(lease) = slot.as_mut().filter(|lease| {
                Arc::ptr_eq(&lease.issuer, &self.identity)
                    && !ids.is_empty()
                    && lease.drained == ids
                    && ack.status == 0
                    && ack.accepted_results as usize == ids.len()
            }) {
                lease.drained.clear();
            }
        });
    }
}

/// Only the mutation that committed the signed block binds its one local delivery.
pub(crate) struct CommittedDagDelivery {
    owner: Option<Arc<()>>,
    signed: crate::dag::DagProposerSignedBlockIntent,
    observation: Option<ConsensusEffectId>,
    gossip: Option<ConsensusEffectId>,
}

impl ApplicationOperationScope<'_> {
    pub(crate) fn bind_committed_dag(
        &self,
        signed: crate::dag::DagProposerSignedBlockIntent,
        observation: Option<ConsensusEffectId>,
        gossip: Option<ConsensusEffectId>,
    ) -> Result<CommittedDagDelivery> {
        let owner = match self {
            Self::Historical => None,
            Self::Mutation(source, _) => Some(Arc::clone(&source.identity)),
            Self::Read(_) => bail!("PRODUCTION_DAG_DELIVERY_MUTATION_REQUIRED"),
        };
        Ok(CommittedDagDelivery {
            owner,
            signed,
            observation,
            gossip,
        })
    }
}

impl CommittedDagDelivery {
    pub(crate) fn is_current(&self, scope: &ApplicationOperationScope<'_>) -> Result<bool> {
        match (&self.owner, scope) {
            (None, ApplicationOperationScope::Historical) => Ok(true),
            (Some(owner), ApplicationOperationScope::Read(action)) => {
                let source = action.source;
                if !Arc::ptr_eq(owner, &source.identity) || !action.guard.is_current() {
                    return Ok(false);
                }
                let bytes = source
                    .storage
                    .dag()
                    .non_finalized_rlp(self.signed.block_hash)?;
                Ok(bytes.as_deref() == Some(self.signed.block_rlp.as_slice()))
            }
            _ => Ok(false),
        }
    }

    pub(crate) fn take_observation(
        &mut self,
    ) -> Option<crate::consensus_application_runtime::ConsensusObservationRequest> {
        Some(
            crate::consensus_application_runtime::ConsensusObservationRequest {
                effect_id: self.observation.take()?,
                kind: 2,
                period: 0,
                hash: self.signed.block_hash.0,
                canonical_rlp: self.signed.block_rlp.clone(),
            },
        )
    }

    pub(crate) fn has_gossip(&self) -> bool {
        self.gossip.is_some()
    }

    fn into_request(self) -> Result<GossipDagBlockRequest> {
        Ok(GossipDagBlockRequest {
            effect_id: self.gossip.context("DAG_GOSSIP_NOT_REQUESTED")?,
            block_hash: self.signed.block_hash.0,
            block_rlp: self.signed.block_rlp,
        })
    }

    pub(crate) fn historical_request(self) -> Result<GossipDagBlockRequest> {
        ensure!(self.owner.is_none(), "PRODUCTION_DAG_LEASE_REQUIRED");
        self.into_request()
    }

    pub(crate) fn open<'a>(
        self,
        scope: &ApplicationOperationScope<'a>,
    ) -> Result<NextProposalEgress<'a>> {
        let ApplicationOperationScope::Read(action) = scope else {
            bail!("PRODUCTION_DAG_DELIVERY_READ_REQUIRED");
        };
        if !self.is_current(scope)? {
            return Ok(NextProposalEgress::Stale);
        }
        let packet = ProposalEgressPacket::Dag(self.into_request()?);
        let lease = action
            .source
            .open_proposal_egress(action.generation, packet.clone())?;
        Ok(NextProposalEgress::Send(packet, lease))
    }
}
