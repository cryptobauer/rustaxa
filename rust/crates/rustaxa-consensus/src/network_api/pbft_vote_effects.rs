//! Sequences vote admission, bundle cancellation and post-admission effects.

use super::*;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct PendingVoteAdmissionContext {
    /// Tarcap version/lane that must execute follow-up effects.
    pub(super) transport_lane: u32,
    /// Peer that supplied the accepted vote.
    pub(super) peer_id: [u8; 64],
    /// Canonical vote hash and serialized payload.
    pub(super) vote_hash: [u8; 32],
    pub(super) vote_rlp: Vec<u8>,
    /// Optional PBFT block bytes attached to a propose vote.
    pub(super) pbft_block_rlp: Vec<u8>,
    pub(super) pbft_block_hash: [u8; 32],
    pub(super) pbft_block_period: u64,
    /// Retained packet payload id for effect correlation.
    pub(super) source_payload_id: u64,
    /// Bundle aggregation identity and member data, when this vote came from
    /// one all-or-nothing preflighted bundle.
    pub(super) bundle: Option<PendingVoteBundleMember>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct PendingVoteBundleMember {
    pub(super) bundle_id: u64,
    pub(super) index: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct PendingVoteBundle {
    completed: Vec<bool>,
}

impl ConsensusNetworkApi {
    /// Routes one PBFT vote ingress decision and queues network effects.
    ///
    /// This is the first authoritative production path behind the external
    /// network/tarcap facade. It still accepts decoded scalar facts while Rust
    /// packet decoding is pending, but sync hints are converted into typed
    /// effects that the network executor drains and reports through this API.
    pub fn ingest_pbft_vote(
        &mut self,
        fact: PbftVoteIngressFact,
        context: NetworkPbftVoteIngressContext,
    ) -> NetworkIngressDecision {
        let plan = plan_pbft_vote_ingress(fact, context.ingress);
        self.decision_from_vote_plan(plan, fact, context)
    }

    /// Preflights and routes one complete PBFT vote bundle.
    ///
    /// Every member is shape-checked before any application effect is queued.
    /// On success, the returned decisions contain one exact admission effect id
    /// per input member. Rust retains a unique aggregation session until all
    /// reports arrive, then emits an accepted-only optimized bundle gossip
    /// effect. Executor failure or slashing cancels the session and remaining
    /// queued admissions without rolling back already published votes.
    pub fn ingest_pbft_vote_bundle(
        &mut self,
        reference: PbftVoteIngressFact,
        votes: Vec<PbftVoteIngressFact>,
        mut contexts: Vec<NetworkPbftVoteIngressContext>,
    ) -> Vec<NetworkIngressDecision> {
        if votes.is_empty() || votes.len() != contexts.len() {
            return Vec::new();
        }
        let first_identity = (
            contexts[0].transport_lane,
            contexts[0].peer_id,
            contexts[0].source_payload_id,
        );
        if contexts.iter().any(|context| {
            (
                context.transport_lane,
                context.peer_id,
                context.source_payload_id,
            ) != first_identity
        }) {
            return Vec::new();
        }
        for context in &mut contexts {
            context.enqueue_admission = true;
        }

        let plans = votes
            .iter()
            .zip(&contexts)
            .map(|(vote, context)| plan_pbft_vote_bundle_ingress(reference, *vote, context.ingress))
            .collect::<Vec<_>>();
        if let Some(index) = plans
            .iter()
            .position(|plan| plan.status != PbftVoteIngressStatus::Accepted)
        {
            return vec![self.decision_from_vote_plan(
                plans[index],
                votes[index],
                contexts[index].clone(),
            )];
        }

        let bundle_id = self.next_vote_bundle_id;
        self.next_vote_bundle_id = self.next_vote_bundle_id.saturating_add(1);
        self.pending_vote_bundles.insert(
            bundle_id,
            PendingVoteBundle {
                completed: vec![false; votes.len()],
            },
        );

        plans
            .into_iter()
            .zip(votes)
            .zip(contexts)
            .enumerate()
            .map(|(index, ((plan, vote), context))| {
                let member = PendingVoteBundleMember { bundle_id, index };
                self.decision_from_vote_plan_with_bundle(plan, vote, context, member)
            })
            .collect()
    }

    fn decision_from_vote_plan(
        &mut self,
        plan: PbftVoteIngressPlan,
        fact: PbftVoteIngressFact,
        context: NetworkPbftVoteIngressContext,
    ) -> NetworkIngressDecision {
        let source_payload_id = context.source_payload_id;
        let before_effects = self.pending_effects.len();
        self.enqueue_vote_plan_effects(plan, fact, &context);
        let should_admit =
            plan.status == PbftVoteIngressStatus::Accepted && context.enqueue_admission;
        let application_effect_id = if should_admit {
            self.enqueue_vote_admission_effect(context, None)
        } else {
            0
        };
        let queued_effect_count = self.pending_effects.len().saturating_sub(before_effects) as u32;

        NetworkIngressDecision {
            payload_id: source_payload_id,
            payload_accepted: source_payload_id != 0,
            routed: true,
            status: plan.status.as_u8(),
            error_code: pbft_vote_ingress_error_code(plan.status).to_owned(),
            queued_effect_count,
            application_effect_id,
        }
    }

    fn decision_from_vote_plan_with_bundle(
        &mut self,
        plan: PbftVoteIngressPlan,
        fact: PbftVoteIngressFact,
        context: NetworkPbftVoteIngressContext,
        bundle: PendingVoteBundleMember,
    ) -> NetworkIngressDecision {
        let source_payload_id = context.source_payload_id;
        let before_effects = self.pending_effects.len();
        self.enqueue_vote_plan_effects(plan, fact, &context);
        let application_effect_id = self.enqueue_vote_admission_effect(context, Some(bundle));
        NetworkIngressDecision {
            payload_id: source_payload_id,
            payload_accepted: source_payload_id != 0,
            routed: true,
            status: plan.status.as_u8(),
            error_code: pbft_vote_ingress_error_code(plan.status).to_owned(),
            queued_effect_count: self.pending_effects.len().saturating_sub(before_effects) as u32,
            application_effect_id,
        }
    }

    fn enqueue_vote_admission_effect(
        &mut self,
        context: NetworkPbftVoteIngressContext,
        bundle: Option<PendingVoteBundleMember>,
    ) -> u64 {
        let vote_hash = context.vote_hash;
        let vote_rlp = context.vote_rlp;
        let pbft_block_rlp = context.pbft_block_rlp;
        let pbft_block_hash = context.pbft_block_hash;
        let vote_effect_id = self.enqueue_effect(NetworkEffect {
            effect_id: 0,
            source_payload_id: context.source_payload_id,
            transport_lane: context.transport_lane,
            kind: NETWORK_EFFECT_KIND_RECORD_CONSENSUS_OBJECT,
            peer_id: context.peer_id,
            packet_kind: 0,
            payload_bytes: vote_rlp.clone(),
            object_kind: NETWORK_OBJECT_KIND_PBFT_VOTE,
            object_hash: vote_hash,
            sync_kind: 0,
            sync_start: 0,
            reason_code: 0,
            dependency_id: 0,
            period: 0,
            round: 0,
        });

        self.pending_vote_admissions.insert(
            vote_effect_id,
            PendingVoteAdmissionContext {
                transport_lane: context.transport_lane,
                peer_id: context.peer_id,
                vote_hash,
                vote_rlp,
                pbft_block_rlp,
                pbft_block_hash,
                pbft_block_period: context.pbft_block_period,
                source_payload_id: context.source_payload_id,
                bundle,
            },
        );
        vote_effect_id
    }

    /// Removes one queued PBFT admission before native sibling execution.
    ///
    /// Only an undrained record-vote effect can be taken. The associated
    /// context is returned to the root-bound service, so canonical bytes never
    /// cross CXX merely to re-enter Rust admission.
    pub(super) fn take_native_vote_admission(
        &mut self,
        effect_id: u64,
    ) -> Option<PendingVoteAdmissionContext> {
        let position = self.pending_effects.iter().position(|effect| {
            effect.effect_id == effect_id
                && effect.kind == NETWORK_EFFECT_KIND_RECORD_CONSENSUS_OBJECT
                && effect.object_kind == NETWORK_OBJECT_KIND_PBFT_VOTE
        })?;
        self.pending_effects.remove(position)?;
        self.pending_vote_admissions.remove(&effect_id)
    }

    /// Converts one root-owned PBFT admission into transport follow-ups.
    ///
    /// Persistence rejection is terminal and queues no dependent work. A
    /// published duplicate is marked known; a published insertion may gossip.
    /// Slashing conflicts cancel the remaining bundle members and expose their
    /// transaction effect only through the operation return value.
    pub(super) fn complete_native_vote_admission(
        &mut self,
        context: PendingVoteAdmissionContext,
        admission: &crate::PbftVoteAdmissionWithSlashingResult,
    ) -> Vec<u64> {
        let add = admission.transaction.outcome.add_outcome.as_ref();
        let intents = admission
            .transaction
            .outcome
            .execution
            .as_ref()
            .map(|execution| execution.pipeline_step.progress_plan.intents.as_slice())
            .unwrap_or_default();
        let result = NetworkEffectResult {
            effect_id: 0,
            kind: NETWORK_EFFECT_KIND_RECORD_CONSENSUS_OBJECT,
            peer_id: context.peer_id,
            packet_kind: 0,
            object_kind: NETWORK_OBJECT_KIND_PBFT_VOTE,
            object_hash: context.vote_hash,
            status: NETWORK_EFFECT_RESULT_STATUS_OK,
            diagnostic: String::new(),
            admission_accepted: admission.transaction.transition_published
                && admission.validation.accepted
                && add.is_some_and(|outcome| outcome.inserted),
            admission_already_present: admission.transaction.transition_published
                && add.is_some_and(|outcome| outcome.duplicate_vote_hash),
            admission_mark_vote_known: admission.transaction.transition_published
                && intents
                    .iter()
                    .any(|intent| matches!(intent, PbftVoteProgressIntent::MarkKnown { .. })),
            admission_gossip_vote: admission.transaction.transition_published
                && intents
                    .iter()
                    .any(|intent| matches!(intent, PbftVoteProgressIntent::GossipVote { .. })),
            admission_report_slashing: admission.slashing_transaction_effect.is_some(),
        };
        self.enqueue_vote_admission_follow_ups(context, &result)
    }

    pub(super) fn enqueue_vote_admission_follow_ups(
        &mut self,
        context: PendingVoteAdmissionContext,
        result: &NetworkEffectResult,
    ) -> Vec<u64> {
        let mut effect_ids = Vec::new();
        let bundle = context.bundle.clone();
        if result.admission_report_slashing {
            if let Some(member) = bundle {
                self.cancel_vote_bundle(member.bundle_id);
            }
            return effect_ids;
        }
        let block_effect_id = if context.pbft_block_rlp.is_empty()
            || !result.admission_accepted && !result.admission_already_present
        {
            0
        } else {
            let effect_id = self.enqueue_effect(NetworkEffect {
                effect_id: 0,
                source_payload_id: context.source_payload_id,
                transport_lane: context.transport_lane,
                kind: NETWORK_EFFECT_KIND_MARK_PEER_KNOWN,
                peer_id: context.peer_id,
                packet_kind: 0,
                payload_bytes: Vec::new(),
                object_kind: NETWORK_OBJECT_KIND_PBFT_BLOCK,
                object_hash: context.pbft_block_hash,
                sync_kind: 0,
                sync_start: 0,
                reason_code: 0,
                dependency_id: 0,
                period: context.pbft_block_period,
                round: 0,
            });
            effect_ids.push(effect_id);
            0
        };

        if result.admission_mark_vote_known || result.admission_already_present {
            effect_ids.push(self.enqueue_effect(NetworkEffect {
                effect_id: 0,
                source_payload_id: context.source_payload_id,
                transport_lane: context.transport_lane,
                kind: NETWORK_EFFECT_KIND_MARK_PEER_KNOWN,
                peer_id: context.peer_id,
                packet_kind: 0,
                payload_bytes: Vec::new(),
                object_kind: NETWORK_OBJECT_KIND_PBFT_VOTE,
                object_hash: context.vote_hash,
                sync_kind: 0,
                sync_start: 0,
                reason_code: 0,
                dependency_id: 0,
                period: 0,
                round: 0,
            }));
        }

        let _ = block_effect_id;

        if let Some(member) = bundle {
            self.record_vote_bundle_admission(member);
        }
        effect_ids
    }

    /// Records one exact-ID-correlated bundle admission result and releases the
    /// private aggregation state after every member completes. Egress is a
    /// separate prepare/snapshot/plan operation owned by the caller's lane.
    fn record_vote_bundle_admission(&mut self, member: PendingVoteBundleMember) {
        let Some(bundle) = self.pending_vote_bundles.get_mut(&member.bundle_id) else {
            return;
        };
        if member.index >= bundle.completed.len() || bundle.completed[member.index] {
            return;
        }
        bundle.completed[member.index] = true;
        if bundle.completed.iter().any(|completed| !completed) {
            return;
        }

        self.pending_vote_bundles
            .remove(&member.bundle_id)
            .expect("bundle exists");
    }

    /// Cancels one bundle aggregation session and removes admission effects
    /// that have not yet crossed the application boundary.
    pub(super) fn cancel_vote_bundle(&mut self, bundle_id: u64) {
        self.pending_vote_bundles.remove(&bundle_id);
        let cancelled_effect_ids = self
            .pending_vote_admissions
            .iter()
            .filter_map(|(effect_id, context)| {
                context
                    .bundle
                    .as_ref()
                    .filter(|bundle| bundle.bundle_id == bundle_id)
                    .map(|_| *effect_id)
            })
            .collect::<HashSet<_>>();
        self.pending_vote_admissions
            .retain(|effect_id, _| !cancelled_effect_ids.contains(effect_id));
        self.pending_effects
            .retain(|effect| !cancelled_effect_ids.contains(&effect.effect_id));
    }
}
