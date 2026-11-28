//! Owns pillar admission facts, cancellation, and ordered peer-known updates.

use super::*;

impl ConsensusNetworkApi {
    pub(super) fn enqueue_pillar_vote_admission_effect(
        &mut self,
        context: NetworkPillarVoteIngressContext,
        vote_hash: [u8; 32],
        vote_period: u64,
        vote_rlp: Vec<u8>,
    ) -> u64 {
        let source_payload_id = context.source_payload_id;
        let effect_id = self.enqueue_effect(NetworkEffect {
            effect_id: 0,
            source_payload_id,
            transport_lane: context.transport_lane,
            kind: NETWORK_EFFECT_KIND_RECORD_CONSENSUS_OBJECT,
            peer_id: context.peer_id,
            packet_kind: 0,
            payload_bytes: vote_rlp.clone(),
            object_kind: NETWORK_OBJECT_KIND_PILLAR_VOTE,
            object_hash: vote_hash,
            sync_kind: 0,
            sync_start: 0,
            reason_code: 0,
            dependency_id: 0,
            period: vote_period,
            round: 0,
        });

        self.pending_pillar_vote_admissions.insert(
            effect_id,
            PendingPillarVoteAdmissionContext {
                transport_lane: context.transport_lane,
                peer_id: context.peer_id,
                vote_hash,
                vote_rlp,
                period: vote_period,
                source_payload_id,
            },
        );
        effect_id
    }

    /// Removes one undrained pillar admission before native sibling execution.
    pub(super) fn take_native_pillar_vote_admission(
        &mut self,
        effect_id: u64,
    ) -> Option<PendingPillarVoteAdmissionContext> {
        let position = self.pending_effects.iter().position(|effect| {
            effect.effect_id == effect_id
                && effect.kind == NETWORK_EFFECT_KIND_RECORD_CONSENSUS_OBJECT
                && effect.object_kind == NETWORK_OBJECT_KIND_PILLAR_VOTE
        })?;
        self.pending_effects.remove(position)?;
        self.pending_pillar_vote_admissions.remove(&effect_id)
    }

    /// Cancels exact not-yet-admitted pillar members after a sibling failure.
    ///
    /// Zero and already-consumed ids are harmless. Both queue and context
    /// storage are cleaned in one network lock epoch, preventing a later drain
    /// or stale executor acknowledgement from resurrecting a partial bundle.
    pub(super) fn cancel_pillar_vote_admissions(&mut self, effect_ids: &[u64]) {
        let ids = effect_ids
            .iter()
            .copied()
            .filter(|effect_id| *effect_id != 0)
            .collect::<HashSet<_>>();
        if ids.is_empty() {
            return;
        }
        self.pending_effects.retain(|effect| {
            !(ids.contains(&effect.effect_id)
                && effect.kind == NETWORK_EFFECT_KIND_RECORD_CONSENSUS_OBJECT
                && effect.object_kind == NETWORK_OBJECT_KIND_PILLAR_VOTE)
        });
        self.pending_pillar_vote_admissions
            .retain(|effect_id, _| !ids.contains(effect_id));
    }

    /// Converts native pillar admission into transport-only follow-up leaves.
    pub(super) fn complete_native_pillar_vote_admission(
        &mut self,
        context: PendingPillarVoteAdmissionContext,
        admission: &PillarVoteSingleAdmissionWithFinalChainPlan,
    ) -> Vec<u64> {
        let result = NetworkEffectResult {
            effect_id: 0,
            kind: NETWORK_EFFECT_KIND_RECORD_CONSENSUS_OBJECT,
            peer_id: context.peer_id,
            packet_kind: 0,
            object_kind: NETWORK_OBJECT_KIND_PILLAR_VOTE,
            object_hash: context.vote_hash,
            status: NETWORK_EFFECT_RESULT_STATUS_OK,
            diagnostic: String::new(),
            admission_accepted: admission.accepted,
            admission_already_present: admission.duplicate,
            admission_mark_vote_known: false,
            admission_gossip_vote: false,
            admission_report_slashing: false,
        };
        self.enqueue_pillar_vote_admission_follow_ups(context, &result)
    }

    pub(super) fn enqueue_pillar_vote_admission_follow_ups(
        &mut self,
        context: PendingPillarVoteAdmissionContext,
        result: &NetworkEffectResult,
    ) -> Vec<u64> {
        let mut effect_ids = Vec::with_capacity(2);
        if result.admission_accepted {
            effect_ids.push(self.enqueue_effect(NetworkEffect {
                effect_id: 0,
                source_payload_id: context.source_payload_id,
                transport_lane: context.transport_lane,
                kind: NETWORK_EFFECT_KIND_MARK_PEER_KNOWN,
                peer_id: context.peer_id,
                packet_kind: 0,
                payload_bytes: Vec::new(),
                object_kind: NETWORK_OBJECT_KIND_PILLAR_VOTE,
                object_hash: context.vote_hash,
                sync_kind: 0,
                sync_start: 0,
                reason_code: 0,
                dependency_id: 0,
                period: context.period,
                round: 0,
            }));
        }

        effect_ids
    }
}
