use super::*;
use crate::consensus_application_runtime::{
    ConsensusObservationReport, ConsensusObservationRequest, ConsensusObserverPort,
    ConsensusRunReason, ConsensusSignReport, ConsensusSignRequest, ConsensusTransportReport,
    ConsensusTransportStatus, ConsensusVrfReport, ConsensusVrfRequest, GossipPillarVoteRequest,
    GossipVoteBundleRequest, GossipVoteRequest, PillarAnchorStateReport, PillarAnchorStateRequest,
    ReportMaliciousPeerRequest,
};
use crate::pbft_manager::PbftManagerRuntimeStateCode;
use std::cell::{Cell, RefCell};

const VRF_SEED: [u8; 32] = [0x88; 32];

#[derive(Clone, Copy, Debug)]
enum FilterWait {
    Elapsed,
    StaleBeforeDeadline,
    StaleAfterDeadline,
    Stopped,
}

struct FilterProcess<'a> {
    fixture: &'a Fixture,
    behavior: FilterWait,
    now_ms: Cell<u64>,
    waits: RefCell<Vec<(u64, u64)>>,
}

impl ConsensusProcessPort for FilterProcess<'_> {
    fn now_millis(&self) -> u64 {
        self.now_ms.get()
    }

    fn unix_time_seconds(&self) -> u64 {
        43
    }

    fn stop_requested(&self, _: u64) -> bool {
        self.fixture.application.core.pbft.manager_snapshot().state
            == PbftManagerRuntimeStateCode::Certify
    }

    fn wait(&self, request: &ConsensusWaitRequest) -> Result<ConsensusWaitReport> {
        let pbft = &self.fixture.application.core.pbft;
        let manager = pbft.manager_snapshot();
        assert_eq!(manager.state, PbftManagerRuntimeStateCode::Filter);
        assert_eq!(
            manager.next_step_time_ms,
            self.now_ms.get() + request.delay_ms
        );
        let tick_id = pbft.runtime_session_next().unwrap().tick_id;
        let mut waits = self.waits.borrow_mut();
        waits.push((tick_id, request.delay_ms));
        assert!(waits.len() <= 2);
        let outcome = match (waits.len(), self.behavior) {
            (1, FilterWait::Stopped) => ConsensusWaitOutcome::Stopped,
            (1, FilterWait::StaleBeforeDeadline | FilterWait::StaleAfterDeadline) => {
                let owner = Arc::clone(&self.fixture.owner);
                std::thread::spawn(move || -> Result<()> {
                    let _operation = owner.begin_mutation()?;
                    Ok(())
                })
                .join()
                .expect("application writer")?;
                self.now_ms.set(match self.behavior {
                    FilterWait::StaleBeforeDeadline => manager.next_step_time_ms - 1,
                    _ => manager.next_step_time_ms + 1,
                });
                ConsensusWaitOutcome::Elapsed
            }
            _ => {
                self.now_ms.set(manager.next_step_time_ms);
                ConsensusWaitOutcome::Elapsed
            }
        };
        Ok(ConsensusWaitReport {
            effect_id: request.effect_id,
            outcome,
        })
    }
}

impl ConsensusSigningPort for FilterProcess<'_> {
    fn sign_digest(&self, _: &ConsensusSignRequest) -> Result<ConsensusSignReport> {
        bail!("unexpected signing during the Filter test")
    }

    fn prove_vrf(&self, request: &ConsensusVrfRequest) -> Result<ConsensusVrfReport> {
        let (_, key) = rustaxa_vdf::vrf::keypair_from_seed(&VRF_SEED)?;
        let proof = rustaxa_vdf::vrf::prove(key.as_slice(), &request.message)?;
        Ok(ConsensusVrfReport {
            effect_id: request.effect_id,
            succeeded: true,
            proof: proof.to_vec(),
            output: rustaxa_vdf::vrf::proof_to_hash(&proof)?.to_vec(),
            error_code: String::new(),
        })
    }
}

impl ConsensusTransportPort for FilterProcess<'_> {
    fn transport_status(&self) -> ConsensusTransportStatus {
        ConsensusTransportStatus {
            available: false,
            packet_queue_over_limit: false,
        }
    }

    fn gossip_vote(&self, _: &GossipVoteRequest) -> Result<ConsensusTransportReport> {
        bail!("unexpected vote gossip during the Filter test")
    }

    fn gossip_vote_bundle(&self, _: &GossipVoteBundleRequest) -> Result<ConsensusTransportReport> {
        bail!("unexpected vote bundle during the Filter test")
    }

    fn gossip_pillar_vote(&self, _: &GossipPillarVoteRequest) -> Result<ConsensusTransportReport> {
        bail!("unexpected pillar vote during the Filter test")
    }

    fn report_malicious_peer(
        &self,
        _: &ReportMaliciousPeerRequest,
    ) -> Result<ConsensusTransportReport> {
        bail!("unexpected peer report during the Filter test")
    }
}

impl ConsensusExecutionPort for FilterProcess<'_> {
    fn load_pillar_anchor_state(
        &self,
        _: &PillarAnchorStateRequest,
    ) -> Result<PillarAnchorStateReport> {
        bail!("unexpected pillar lookup during the Filter test")
    }
}

impl ConsensusObserverPort for FilterProcess<'_> {
    fn observe(&self, _: &ConsensusObservationRequest) -> Result<ConsensusObservationReport> {
        bail!("unexpected observation during the Filter test")
    }
}

#[test]
fn bound_filter_observes_round_deadline_after_wait_restart() -> Result<()> {
    let signing_key = k256::ecdsa::SigningKey::from_slice(&[0x77; 32])?;
    let public_key = signing_key.verifying_key().to_sec1_point(false);
    let node_public_key: [u8; 64] = public_key.as_bytes()[1..].try_into()?;
    let address: [u8; 20] =
        rustaxa_types::keccak256(&node_public_key).as_bytes()[12..].try_into()?;
    let (vrf_public_key, _) = rustaxa_vdf::vrf::keypair_from_seed(&VRF_SEED)?;
    for behavior in [
        FilterWait::Elapsed,
        FilterWait::StaleBeforeDeadline,
        FilterWait::StaleAfterDeadline,
        FilterWait::Stopped,
    ] {
        let fixture = restore_configured_fixture(false, |bootstrap| {
            bootstrap.final_chain.genesis_dpos.delegation_delay = 1;
            bootstrap
                .final_chain
                .genesis_validators
                .push(GenesisValidator {
                    address,
                    vrf_key: vrf_public_key,
                    total_stake: vec![10],
                    delegations: Vec::new(),
                    metadata: rustaxa_types::GenesisValidatorMetadata::default(),
                });
            bootstrap
                .consensus
                .signing_identities
                .push(SigningIdentity {
                    wallet_index: 0,
                    address,
                    node_public_key,
                    vrf_public_key,
                });
        })?;
        let pbft = &fixture.application.core.pbft;
        {
            // Round 2 has no prior-round decision, so it can enter Filter without drafting a block.
            let _operation = fixture.owner.begin_mutation()?;
            pbft.reset_consensus(2)?;
        }
        let proposal = pbft.manager_snapshot();
        assert_eq!(proposal.state, PbftManagerRuntimeStateCode::ValueProposal);
        assert_eq!(proposal.round, 2);
        let deadline = 2 * proposal.current_round_lambda_ms;
        let process = FilterProcess {
            fixture: &fixture,
            behavior,
            now_ms: Cell::new(0),
            waits: RefCell::new(Vec::new()),
        };
        let exit = fixture
            .application
            .run(&process, &process, &process, &process, &process)?;
        let manager = pbft.manager_snapshot();
        assert_eq!(exit.reason, ConsensusRunReason::Stopped, "{behavior:?}");
        assert!(pbft.runtime_session_next().is_none(), "{behavior:?}");
        assert_eq!((manager.period, manager.round), (proposal.period, 2));
        let (state, elapsed_ms, waits) = match behavior {
            FilterWait::Elapsed => (
                PbftManagerRuntimeStateCode::Certify,
                deadline,
                vec![(1, deadline)],
            ),
            FilterWait::StaleBeforeDeadline => (
                PbftManagerRuntimeStateCode::Certify,
                deadline,
                vec![(1, deadline), (2, 1)],
            ),
            FilterWait::StaleAfterDeadline => (
                PbftManagerRuntimeStateCode::Certify,
                deadline + 1,
                vec![(1, deadline)],
            ),
            FilterWait::Stopped => (PbftManagerRuntimeStateCode::Filter, 0, vec![(1, deadline)]),
        };
        assert_eq!(manager.state, state, "{behavior:?}");
        assert_eq!(process.now_ms.get(), elapsed_ms, "{behavior:?}");
        assert_eq!(process.waits.into_inner(), waits, "{behavior:?}");
    }
    Ok(())
}
