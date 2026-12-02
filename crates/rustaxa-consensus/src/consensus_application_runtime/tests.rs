use super::*;
use crate::pbft_manager::{PbftManagerSleepFact, plan_pbft_manager_sleep_until_next_step};
use std::sync::Mutex;

struct FakeProcess {
    outcome: ConsensusWaitOutcome,
    stale: bool,
}

struct RecordingObserver {
    requests: Mutex<Vec<ConsensusObservationRequest>>,
    fail: bool,
    stale: bool,
}

impl ConsensusObserverPort for RecordingObserver {
    fn observe(&self, request: &ConsensusObservationRequest) -> Result<ConsensusObservationReport> {
        self.requests.lock().unwrap().push(request.clone());
        if self.fail {
            bail!("INJECTED_OBSERVER_FAILURE");
        }
        Ok(ConsensusObservationReport {
            effect_id: ConsensusEffectId {
                generation: request.effect_id.generation,
                sequence: request.effect_id.sequence + u64::from(self.stale),
            },
            succeeded: !self.stale,
            error_code: if self.stale {
                "INJECTED_STALE_OBSERVER_REPORT".to_owned()
            } else {
                String::new()
            },
        })
    }
}

impl ConsensusProcessPort for FakeProcess {
    fn now_millis(&self) -> u64 {
        7
    }
    fn unix_time_seconds(&self) -> u64 {
        7
    }
    fn wait(&self, request: &ConsensusWaitRequest) -> Result<ConsensusWaitReport> {
        Ok(ConsensusWaitReport {
            effect_id: ConsensusEffectId {
                generation: request.effect_id.generation,
                sequence: request.effect_id.sequence + u64::from(self.stale),
            },
            outcome: self.outcome,
        })
    }
    fn stop_requested(&self, _generation: u64) -> bool {
        self.outcome == ConsensusWaitOutcome::Stopped
    }
}

struct FakeSigner {
    succeed: bool,
}
impl ConsensusSigningPort for FakeSigner {
    fn sign_digest(&self, request: &ConsensusSignRequest) -> Result<ConsensusSignReport> {
        Ok(ConsensusSignReport {
            effect_id: request.effect_id,
            succeeded: self.succeed,
            signature: if self.succeed {
                vec![9; 65]
            } else {
                Vec::new()
            },
            error_code: if self.succeed {
                String::new()
            } else {
                "SIGN_REJECTED".into()
            },
        })
    }
    fn prove_vrf(&self, request: &ConsensusVrfRequest) -> Result<ConsensusVrfReport> {
        Ok(ConsensusVrfReport {
            effect_id: request.effect_id,
            succeeded: false,
            proof: Vec::new(),
            output: Vec::new(),
            error_code: "UNUSED".into(),
        })
    }
}

struct FakeTransport {
    succeed: bool,
    stale: bool,
}

struct FailOnceTransport {
    calls: std::sync::atomic::AtomicUsize,
}

impl FakeTransport {
    fn report(&self, effect_id: ConsensusEffectId) -> ConsensusTransportReport {
        ConsensusTransportReport {
            effect_id: ConsensusEffectId {
                generation: effect_id.generation,
                sequence: effect_id.sequence + u64::from(self.stale),
            },
            succeeded: self.succeed,
            error_code: if self.succeed {
                String::new()
            } else {
                "TRANSPORT_REJECTED".into()
            },
        }
    }
}
impl ConsensusTransportPort for FakeTransport {
    fn gossip_vote(&self, request: &GossipVoteRequest) -> Result<ConsensusTransportReport> {
        Ok(self.report(request.effect_id))
    }
    fn gossip_vote_bundle(
        &self,
        request: &GossipVoteBundleRequest,
    ) -> Result<ConsensusTransportReport> {
        Ok(self.report(request.effect_id))
    }
    fn gossip_pillar_vote(
        &self,
        request: &GossipPillarVoteRequest,
    ) -> Result<ConsensusTransportReport> {
        Ok(self.report(request.effect_id))
    }
    fn transport_status(&self) -> ConsensusTransportStatus {
        ConsensusTransportStatus {
            available: true,
            packet_queue_over_limit: false,
        }
    }
    fn report_malicious_peer(
        &self,
        request: &ReportMaliciousPeerRequest,
    ) -> Result<ConsensusTransportReport> {
        Ok(self.report(request.effect_id))
    }
}

impl ConsensusTransportPort for FailOnceTransport {
    fn gossip_vote(&self, request: &GossipVoteRequest) -> Result<ConsensusTransportReport> {
        let call = self.calls.fetch_add(1, Ordering::AcqRel);
        Ok(ConsensusTransportReport {
            effect_id: request.effect_id,
            succeeded: call > 0,
            error_code: if call == 0 {
                "TRANSPORT_REJECTED".to_owned()
            } else {
                String::new()
            },
        })
    }

    fn gossip_vote_bundle(
        &self,
        _request: &GossipVoteBundleRequest,
    ) -> Result<ConsensusTransportReport> {
        unreachable!("test batch contains only one vote request")
    }

    fn gossip_pillar_vote(
        &self,
        _request: &GossipPillarVoteRequest,
    ) -> Result<ConsensusTransportReport> {
        unreachable!("test batch contains only one vote request")
    }

    fn transport_status(&self) -> ConsensusTransportStatus {
        ConsensusTransportStatus {
            available: true,
            packet_queue_over_limit: false,
        }
    }

    fn report_malicious_peer(
        &self,
        _request: &ReportMaliciousPeerRequest,
    ) -> Result<ConsensusTransportReport> {
        unreachable!("scheduled gossip never reports peers")
    }
}

fn identity() -> SigningIdentity {
    SigningIdentity {
        wallet_index: 0,
        address: [1; 20],
        node_public_key: [2; 64],
        vrf_public_key: [3; 32],
    }
}

mod dag_proposer;
mod effects;
mod pillar_startup;
mod timing;
