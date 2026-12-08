//! Admits bundle members in order and cancels pending effects after failure.

use super::*;

impl ConsensusNetworkService {
    /// Runs composed bundle routing with an injected authoritative admission task.
    ///
    /// The injection is internal testability for infrastructure failures. Any
    /// admission error cancels every not-yet-admitted member before it escapes,
    /// so no obsolete application effect can later be acknowledged as success.
    pub(in crate::network::service) fn ingest_and_admit_pbft_vote_bundle_with(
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
