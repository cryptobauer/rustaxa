//! Checks local DAG delivery after a real application generation change.

use super::*;
use crate::consensus_application_runtime::{
    ConsensusApplicationRuntime, ConsensusExecutionPort, ConsensusObservationReport,
    ConsensusObservationRequest, ConsensusObserverPort, ConsensusProcessPort, ConsensusRunReason,
    ConsensusSignReport, ConsensusSignRequest, ConsensusSigningPort, ConsensusTransportPort,
    ConsensusTransportReport, ConsensusTransportStatus, ConsensusVrfReport, ConsensusVrfRequest,
    GossipDagBlockRequest, GossipPillarVoteRequest, GossipVoteBundleRequest, GossipVoteRequest,
    PillarAnchorStateReport, PillarAnchorStateRequest, ReportMaliciousPeerRequest,
};
use crate::dag_transaction_service::tests::packing_fixture::insert_pack_transaction;
use crate::{
    NETWORK_EGRESS_FAMILY_DAG_BLOCK, NetworkEgressPlanRequest, NetworkEgressPrepareRequest,
    NetworkPbftSyncPeerCandidate, NetworkPbftSyncStartRequest,
};
use k256::ecdsa::signature::hazmat::PrehashSigner;
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const VRF_SEED: [u8; 32] = [0x88; 32];

struct DeliveryPorts<'a> {
    application: &'a BoundConsensusApplication,
    signing_key: k256::ecdsa::SigningKey,
    vrf_secret: Vec<u8>,
    stop: Arc<AtomicBool>,
    case: Case,
    pending: Cell<Option<u64>>,
    waits: Cell<u16>,
    observations: RefCell<Vec<ConsensusObservationRequest>>,
    sends: RefCell<Vec<GossipDagBlockRequest>>,
}

impl ConsensusProcessPort for DeliveryPorts<'_> {
    fn now_millis(&self) -> u64 {
        0
    }

    fn unix_time_seconds(&self) -> u64 {
        43
    }

    fn wait(&self, request: &ConsensusWaitRequest) -> Result<ConsensusWaitReport> {
        if self.case == Case::Sync && !self.observations.borrow().is_empty() {
            self.stop.store(true, Ordering::SeqCst);
        }
        let count = self.waits.get();
        ensure!(count < 1_000, "DAG delivery proof did not finish");
        self.waits.set(count + 1);
        std::thread::sleep(std::time::Duration::from_millis(1));
        Ok(ConsensusWaitReport {
            effect_id: request.effect_id,
            outcome: ConsensusWaitOutcome::Elapsed,
        })
    }

    fn stop_requested(&self, _: u64) -> bool {
        self.stop.load(Ordering::SeqCst) || !self.sends.borrow().is_empty()
    }
}

impl ConsensusSigningPort for DeliveryPorts<'_> {
    fn sign_digest(&self, request: &ConsensusSignRequest) -> Result<ConsensusSignReport> {
        let (signature, recovery) = self.signing_key.sign_prehash(&request.digest)?;
        let mut signature = signature.to_bytes().to_vec();
        signature.push(recovery.to_byte());
        Ok(ConsensusSignReport {
            effect_id: request.effect_id,
            succeeded: true,
            signature,
            error_code: String::new(),
        })
    }

    fn prove_vrf(&self, request: &ConsensusVrfRequest) -> Result<ConsensusVrfReport> {
        let proof = rustaxa_vdf::vrf::prove(&self.vrf_secret, &request.message)?;
        Ok(ConsensusVrfReport {
            effect_id: request.effect_id,
            succeeded: true,
            output: rustaxa_vdf::vrf::proof_to_hash(&proof)?.to_vec(),
            proof: proof.to_vec(),
            error_code: String::new(),
        })
    }
}

fn acknowledged(effect_id: crate::ConsensusEffectId) -> ConsensusTransportReport {
    ConsensusTransportReport {
        effect_id,
        succeeded: true,
        error_code: String::new(),
    }
}

impl ConsensusTransportPort for DeliveryPorts<'_> {
    fn transport_status(&self) -> ConsensusTransportStatus {
        let pressure = self.case == Case::Pressure && !self.observations.borrow().is_empty();
        if pressure {
            self.stop.store(true, Ordering::SeqCst);
        }
        ConsensusTransportStatus {
            available: true,
            packet_queue_over_limit: pressure,
        }
    }

    fn gossip_vote(&self, request: &GossipVoteRequest) -> Result<ConsensusTransportReport> {
        Ok(acknowledged(request.effect_id))
    }

    fn gossip_vote_bundle(
        &self,
        request: &GossipVoteBundleRequest,
    ) -> Result<ConsensusTransportReport> {
        Ok(acknowledged(request.effect_id))
    }

    fn gossip_pillar_vote(
        &self,
        request: &GossipPillarVoteRequest,
    ) -> Result<ConsensusTransportReport> {
        Ok(acknowledged(request.effect_id))
    }

    fn report_malicious_peer(
        &self,
        request: &ReportMaliciousPeerRequest,
    ) -> Result<ConsensusTransportReport> {
        Ok(acknowledged(request.effect_id))
    }

    fn gossip_dag_block(
        &self,
        request: &GossipDagBlockRequest,
    ) -> Result<ConsensusTransportReport> {
        self.sends.borrow_mut().push(request.clone());
        for lane in [6, 5] {
            let preparation =
                self.application
                    .network_prepare_egress(NetworkEgressPrepareRequest {
                        family: NETWORK_EGRESS_FAMILY_DAG_BLOCK,
                        transport_lane: lane,
                        source_payload_id: request.effect_id.sequence,
                        source_peer_id: [0; 64],
                        rebroadcast: false,
                        object_hash: request.block_hash,
                        payload_bytes: request.block_rlp.clone(),
                        related_payload_bytes: Vec::new(),
                    })?;
            if self.case == Case::Interrupt || (self.case == Case::Partial && lane == 5) {
                self.pending.set(Some(preparation.token));
                return Ok(ConsensusTransportReport {
                    succeeded: false,
                    error_code: "interrupted after preparation".into(),
                    ..acknowledged(request.effect_id)
                });
            }
            self.application
                .network_plan_egress(NetworkEgressPlanRequest {
                    token: preparation.token,
                    peers: Vec::new(),
                })?;
            let batch =
                self.application
                    .network_drain_work(lane, request.effect_id.sequence, true, 16)?;
            ensure!(
                batch.status == 0 && batch.effects.is_empty() && !batch.more_available,
                "empty-peer DAG egress did not finish"
            );
        }
        Ok(acknowledged(request.effect_id))
    }
}

impl ConsensusExecutionPort for DeliveryPorts<'_> {
    fn check_proposal_transactions(
        &self,
        _: &[u8],
        _: u64,
    ) -> Result<Option<crate::ProposalExecutionCheck>> {
        Ok(Some(crate::ProposalExecutionCheck::Invalid))
    }

    fn load_pillar_anchor_state(
        &self,
        _: &PillarAnchorStateRequest,
    ) -> Result<PillarAnchorStateReport> {
        bail!("unexpected pillar state read during local DAG delivery")
    }
}

impl ConsensusObserverPort for DeliveryPorts<'_> {
    fn observe(&self, request: &ConsensusObservationRequest) -> Result<ConsensusObservationReport> {
        self.observations.borrow_mut().push(request.clone());
        Ok(ConsensusObservationReport {
            effect_id: request.effect_id,
            succeeded: true,
            error_code: String::new(),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Case {
    Control,
    Mutation,
    Stop,
    Pressure,
    Sync,
    Interrupt,
    Partial,
}

#[test]
fn bound_dag_delivery_checks_current_authority_after_commit() -> Result<()> {
    let signing_key = k256::ecdsa::SigningKey::from_slice(&[0x77; 32])?;
    let public_key = signing_key.verifying_key().to_sec1_point(false);
    let node_public_key: [u8; 64] = public_key.as_bytes()[1..].try_into()?;
    let address: [u8; 20] =
        rustaxa_types::keccak256(&node_public_key).as_bytes()[12..].try_into()?;
    let (vrf_public_key, vrf_secret) = rustaxa_vdf::vrf::keypair_from_seed(&VRF_SEED)?;
    let mut expected_inputs = None;
    for (case, stage, expected) in [
        (Case::Control, 2, (1, 1)),
        (Case::Mutation, 0, (1, 1)),
        (Case::Mutation, 1, (1, 1)),
        (Case::Stop, 0, (0, 0)),
        (Case::Stop, 1, (1, 0)),
        (Case::Pressure, 1, (1, 0)),
        (Case::Sync, 1, (1, 0)),
        (Case::Partial, 1, (1, 1)),
        (Case::Interrupt, 1, (1, 1)),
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
            bootstrap
                .consensus
                .dag_transaction
                .sortition
                .params
                .vrf
                .threshold_upper = u16::MAX;
            bootstrap
                .consensus
                .dag_transaction
                .sortition
                .params
                .vdf
                .difficulty_min = 1;
            bootstrap
                .consensus
                .dag_transaction
                .sortition
                .params
                .vdf
                .difficulty_max = 1;
        })?;
        fixture.application.enable_dag_proposal_metrics();
        let transaction = insert_pack_transaction(
            &fixture.application.core.dag_transaction,
            &k256::ecdsa::SigningKey::from_slice(&[0x71; 32])?,
        )?;
        let stop = Arc::new(AtomicBool::new(false));
        let observed_generation = Arc::new(AtomicU64::new(0));
        let owner = Arc::clone(&fixture.owner);
        let stop_at_pause = Arc::clone(&stop);
        let pbft = Arc::clone(&fixture.application.core.pbft);
        let generation_at_pause = Arc::clone(&observed_generation);
        if stage < 2 {
            ConsensusApplicationRuntime::arm_dag_delivery(stage, move || {
                drop(owner.begin_mutation().expect("first unrelated mutation"));
                let mutation = owner.begin_mutation().expect("delivery pause mutation");
                generation_at_pause.store(mutation.generation(), Ordering::SeqCst);
                if case == Case::Stop {
                    stop_at_pause.store(true, Ordering::SeqCst);
                }
                if case == Case::Sync {
                    let result = pbft
                        .network_service()
                        .begin_pbft_sync(NetworkPbftSyncStartRequest {
                            start: true,
                            now_ms: 0,
                            local_pbft_synced_period: 0,
                            local_pbft_chain_size: 0,
                            candidates: vec![NetworkPbftSyncPeerCandidate {
                                peer_id: [7; 64],
                                pbft_chain_size: 20,
                                dag_level: 20,
                                is_light_node: false,
                                light_node_history: 0,
                                peer_dag_synced: false,
                                peer_dag_syncing: false,
                                dag_sync_allowed: true,
                            }],
                        })
                        .expect("begin sync during delivery");
                    assert!(result.started);
                }
            });
        }
        let ports = DeliveryPorts {
            application: &fixture.application,
            signing_key: signing_key.clone(),
            vrf_secret: vrf_secret.to_vec(),
            case,
            stop,
            pending: Cell::new(None),
            waits: Cell::new(0),
            observations: RefCell::new(Vec::new()),
            sends: RefCell::new(Vec::new()),
        };
        let exit = fixture
            .application
            .run(&ports, &ports, &ports, &ports, &ports)?;
        assert_eq!(exit.reason, ConsensusRunReason::Stopped);
        assert!(!ConsensusApplicationRuntime::dag_delivery_pending());
        assert_eq!(observed_generation.load(Ordering::SeqCst) != 0, stage < 2);
        assert_eq!(
            fixture.application.query_dag_metrics()?.proposals.accepted,
            1
        );
        let level = fixture.storage.dag().last_level()?;
        ensure!(level > 0, "accepted DAG has no durable level");
        let hashes = fixture.storage.dag().hashes_at_level(level)?;
        assert_eq!(hashes.len(), 1);
        let hash = hashes[0];
        let canonical = fixture
            .storage
            .dag()
            .by_hash_rlp_optional(hash)?
            .context("accepted DAG has no durable bytes")?;
        assert_eq!(
            crate::dag::dag_manager_block_from_rlp(&canonical)?.hash,
            hash
        );
        let observations = ports.observations.borrow();
        let dag = observations
            .iter()
            .filter(|request| request.kind == 2)
            .collect::<Vec<_>>();
        for item in &dag {
            assert_eq!(item.hash, hash.0);
            assert_eq!(item.canonical_rlp, canonical);
        }
        let sends = ports.sends.borrow();
        for send in sends.iter() {
            assert_eq!(send.block_hash, hash.0);
            assert_eq!(send.block_rlp, canonical);
        }
        // The proposer reads the wall clock before signing each block. The
        // timestamp, signature and block hash can differ between fixtures.
        let block = fixture.storage.dag().by_hash(hash)?;
        assert_eq!(block.recover_sender().map(|sender| sender.0), Some(address));
        assert_eq!(block.transactions, [transaction.hash]);
        let inputs = (
            block.pivot,
            block.level,
            block.vdf,
            block.tips,
            block.transactions,
            block.gas_estimation,
        );
        assert_eq!(
            expected_inputs.get_or_insert_with(|| inputs.clone()),
            &inputs
        );
        assert_eq!((dag.len(), sends.len()), expected, "{case:?} stage {stage}");
        if case == Case::Control {
            reject_changed_delivery(&fixture.application, hash, &canonical)?;
        }
        if matches!(case, Case::Interrupt | Case::Partial) {
            let token = ports.pending.get().context("missing preparation")?;
            assert!(!fixture.application.network_cancel_egress(token)?);
        }
    }
    Ok(())
}

fn reject_changed_delivery(
    application: &BoundConsensusApplication,
    hash: H256,
    canonical: &[u8],
) -> Result<()> {
    let foreign = fixture()?;
    let mut changed = canonical.to_vec();
    changed.push(0);
    for (issuer, block_hash, block_rlp) in [
        (&foreign.application, hash, canonical.to_vec()),
        (application, hash, changed),
        (application, H256::zero(), canonical.to_vec()),
    ] {
        let delivery = issuer.core.composition.mutation()?.bind_committed_dag(
            crate::dag::DagProposerSignedBlockIntent {
                block_hash,
                block_rlp,
            },
            None,
            Some(ConsensusEffectId {
                generation: 1,
                sequence: 7,
            }),
        )?;
        let read = application.core.composition.callback()?;
        assert!(!delivery.is_current(&read)?);
        assert!(matches!(delivery.open(&read)?, NextProposalEgress::Stale));
    }
    Ok(())
}
