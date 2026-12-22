//! Checks proposal outcome counts at the native DAG driver boundary.

use super::*;
use crate::DagProposalCounts;
use crate::dag::DagManagerState;
use crate::dag_transaction_service::tests::{
    PROPOSER_VRF_SECRET, final_chain_with_proposer, packing_fixture::insert_pack_transaction,
    proposer_begin_input, service_config,
};
use ethereum_types::H256;
use k256::ecdsa::SigningKey;
use k256::ecdsa::signature::hazmat::PrehashSigner;
use rustaxa_storage::{Config, Storage};
use rustaxa_vdf::vrf;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DriverCase {
    Idle,
    FilterExpired,
    Stopped,
    StopAtSigning,
    SyncAtSigning,
    Stale,
    Invalid,
    Rejected,
    Accepted,
}

struct ProposerPorts<'a> {
    dag: &'a DagTransactionService,
    pbft: &'a PbftService,
    case: DriverCase,
    interrupted: Cell<bool>,
    wait_count: Cell<u16>,
}

impl ProposerPorts<'_> {
    fn replace_pivot(&self) -> Result<()> {
        self.dag.lock_dag()?.state = DagManagerState::new(H256::repeat_byte(9), 32)?;
        Ok(())
    }
}

impl ConsensusProcessPort for ProposerPorts<'_> {
    fn now_millis(&self) -> u64 {
        if self.case == DriverCase::FilterExpired && self.interrupted.get() {
            500
        } else {
            0
        }
    }

    fn unix_time_seconds(&self) -> u64 {
        0
    }

    fn stop_requested(&self, _: u64) -> bool {
        if self.case == DriverCase::FilterExpired {
            return false;
        }
        if !self.interrupted.replace(true) {
            match self.case {
                DriverCase::Stale => self.replace_pivot().unwrap(),
                DriverCase::Invalid => assert!(self.dag.abort_proposer_session(1).unwrap()),
                _ => {}
            }
        }
        if matches!(
            self.case,
            DriverCase::StopAtSigning | DriverCase::SyncAtSigning
        ) && self.dag.next_proposer_session(1).unwrap().action
            == DagProposerSessionAction::SignBlock
        {
            if self.case == DriverCase::StopAtSigning {
                return true;
            }
            use crate::network::service::{
                NetworkPbftSyncPeerCandidate, NetworkPbftSyncStartRequest,
            };
            let sync = self
                .pbft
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
                .unwrap();
            assert!(sync.started);
        }
        self.case == DriverCase::Stopped
    }

    fn wait(&self, request: &ConsensusWaitRequest) -> Result<ConsensusWaitReport> {
        let count = self.wait_count.get();
        ensure!(count < 1_000, "test VDF must finish within the wait limit");
        self.wait_count.set(count + 1);
        std::thread::sleep(Duration::from_millis(1));
        Ok(ConsensusWaitReport {
            effect_id: request.effect_id,
            outcome: ConsensusWaitOutcome::Elapsed,
        })
    }
}

impl ConsensusSigningPort for ProposerPorts<'_> {
    fn prove_vrf(&self, request: &ConsensusVrfRequest) -> Result<ConsensusVrfReport> {
        if self.case == DriverCase::FilterExpired {
            self.interrupted.set(true);
        }
        let proof = vrf::prove(&PROPOSER_VRF_SECRET, &request.message)?;
        let public_key = vrf::public_key_from_secret(&PROPOSER_VRF_SECRET)?;
        let output = vrf::verify_output(&public_key, &proof, &request.message)?
            .context("test proposer VRF output")?;
        Ok(ConsensusVrfReport {
            effect_id: request.effect_id,
            succeeded: true,
            proof: proof.to_vec(),
            output: output.to_vec(),
            error_code: String::new(),
        })
    }

    fn sign_digest(&self, request: &ConsensusSignRequest) -> Result<ConsensusSignReport> {
        if self.case == DriverCase::Rejected {
            self.replace_pivot()?;
        } else {
            assert_eq!(self.case, DriverCase::Accepted);
        }
        let key = SigningKey::from_slice(&[0x44; 32])?;
        let (signature, recovery_id) = key.sign_prehash(&request.digest)?;
        let mut signature = signature.to_bytes().to_vec();
        signature.push(recovery_id.to_byte());
        Ok(ConsensusSignReport {
            effect_id: request.effect_id,
            succeeded: true,
            signature,
            error_code: String::new(),
        })
    }
}

impl ConsensusExecutionPort for ProposerPorts<'_> {
    fn load_pillar_anchor_state(
        &self,
        _: &PillarAnchorStateRequest,
    ) -> Result<PillarAnchorStateReport> {
        bail!("DAG proposal does not load pillar state")
    }

    fn estimate_dag_transaction_gas(
        &self,
        request: &DagGasEstimateRequest,
    ) -> Result<DagGasEstimateReport> {
        Ok(DagGasEstimateReport {
            effect_id: request.effect_id,
            succeeded: true,
            observed_block: 0,
            estimates: request
                .transactions
                .iter()
                .map(|transaction| DagGasEstimateResult {
                    hash: transaction.hash,
                    gas_used: 21_000,
                    result_rlp: Vec::new(),
                })
                .collect(),
            error_code: String::new(),
        })
    }
}

#[test]
fn dag_driver_counts_terminal_attempts_and_skips_idle_ticks() -> Result<()> {
    for (case, expected) in [
        (
            DriverCase::Accepted,
            DagProposalCounts {
                accepted: 1,
                ..DagProposalCounts::default()
            },
        ),
        (DriverCase::Idle, DagProposalCounts::default()),
        (DriverCase::FilterExpired, DagProposalCounts::default()),
        (
            DriverCase::StopAtSigning,
            DagProposalCounts {
                cancelled: 1,
                ..DagProposalCounts::default()
            },
        ),
        (
            DriverCase::SyncAtSigning,
            DagProposalCounts {
                cancelled: 1,
                ..DagProposalCounts::default()
            },
        ),
        (
            DriverCase::Stopped,
            DagProposalCounts {
                cancelled: 1,
                ..DagProposalCounts::default()
            },
        ),
        (
            DriverCase::Stale,
            DagProposalCounts {
                cancelled: 1,
                ..DagProposalCounts::default()
            },
        ),
        (
            DriverCase::Invalid,
            DagProposalCounts {
                failed: 1,
                ..DagProposalCounts::default()
            },
        ),
        (
            DriverCase::Rejected,
            DagProposalCounts {
                rejected: 1,
                ..DagProposalCounts::default()
            },
        ),
    ] {
        let directory = tempfile::tempdir()?;
        let storage = Arc::new(Storage::new(Config::new(directory.path().into()))?);
        let mut config = service_config();
        config.sortition.params.vrf.threshold_upper = u16::MAX;
        let dag = DagTransactionService::restore(storage.clone(), config)?;
        dag.enable_dag_proposal_metrics();
        if case != DriverCase::Idle {
            let key = SigningKey::from_slice(&[0x71; 32])?;
            insert_pack_transaction(&dag, &key)?;
        }
        let input = proposer_begin_input();
        let final_chain = final_chain_with_proposer(storage.clone(), input.proposer_address);
        let pbft = PbftService::restore(storage, crate::pbft::service::test_config(0))?;
        let runtime = ConsensusApplicationRuntime::new(vec![identity()], 100)?;
        let ports = ProposerPorts {
            dag: &dag,
            pbft: &pbft,
            case,
            interrupted: Cell::new(false),
            wait_count: Cell::new(0),
        };
        let observer = RecordingObserver {
            requests: Mutex::new(Vec::new()),
            fail: false,
            stale: false,
        };
        let generation = runtime.begin_run()?;
        let opportunity = if case == DriverCase::FilterExpired {
            pbft.transition_to_filter()?;
            let snapshot = pbft.manager_snapshot();
            assert_eq!(snapshot.state, PbftManagerRuntimeStateCode::Filter);
            Some(super::super::dag_proposer::FilterOpportunity {
                period: snapshot.period,
                round: snapshot.round,
                deadline_ms: snapshot.next_step_time_ms,
                cutoff_ms: 500,
            })
        } else {
            None
        };
        let result = runtime.drive_dag_proposer(
            generation,
            0,
            input,
            &ConsensusRuntimeServices {
                dag: &dag,
                pbft: &pbft,
                final_chain: &final_chain,
            },
            &ports,
            &FinalizationPorts {
                signer: &ports,
                transport: &FakeTransport {
                    succeed: true,
                    stale: false,
                },
                evm: &ports,
                observer: &observer,
            },
            opportunity,
        )?;
        if case == DriverCase::FilterExpired {
            assert!(ports.interrupted.get());
            assert_eq!(ports.wait_count.get(), 0);
            assert!(!dag.abort_proposer_session(1)?);
        }
        assert_eq!(result, case == DriverCase::Accepted, "{case:?}");
        assert_eq!(dag.dag_metrics()?.proposals, expected, "{case:?}");
        assert_eq!(
            observer.requests.lock().unwrap().len(),
            usize::from(case == DriverCase::Accepted),
            "{case:?}"
        );
    }
    Ok(())
}

#[test]
fn verified_sibling_requires_live_transactions_and_unchanged_head() -> Result<()> {
    use rustaxa_vdf::prover::CancellationToken;
    use rustaxa_vdf::vdf_sortition::{
        VdfSortitionProofOutcome, encode_vdf_sortition_payload, prove_vdf_sortition,
    };
    for (remove, advance) in [(false, false), (true, false), (false, true)] {
        let directory = tempfile::tempdir()?;
        let storage = Arc::new(Storage::new(Config::new(directory.path().into()))?);
        let mut config = service_config();
        config.sortition.params.vrf.threshold_upper = u16::MAX;
        config.sortition.params.vdf.difficulty_min = 3;
        config.sortition.params.vdf.difficulty_max = 3;
        let dag = DagTransactionService::restore(storage.clone(), config)?;
        let input = proposer_begin_input();
        let address = input.proposer_address;
        let key = input.wallet_vrf_public_key;
        let chain = final_chain_with_proposer(storage.clone(), address);
        let tx = insert_pack_transaction(&dag, &SigningKey::from_slice(&[0x71; 32])?)?;
        let id = dag.begin_proposer_session(input)?;
        let step = dag.report_proposer_final_chain_facts_with_final_chain(id, &chain)?;
        let proof = vrf::prove(&PROPOSER_VRF_SECRET, &step.vrf_input)?;
        let output = vrf::verify_output(&key, &proof, &step.vrf_input)?.unwrap();
        dag.report_proposer_vrf(
            id,
            DagProposerVrfReport {
                proof: proof.to_vec(),
                output: output.to_vec(),
            },
        )?;
        let launch = dag
            .prepare_proposer_pack(DagProposerPackPrepareRequest {
                session_id: id,
                network_throttled: false,
                min_transaction_gas: 21_000,
                estimate_gas_limit: 200_000,
                last_block_number: 0,
            })?
            .session;
        assert_eq!(launch.action, DagProposerSessionAction::StartVdf);
        let VdfSortitionProofOutcome::Completed(payload) = prove_vdf_sortition(
            &launch.vrf_proof,
            &launch.vdf_message,
            launch.vdf_difficulty,
            launch.sortition_params.vdf.lambda_bound,
            &CancellationToken::new(),
        )?
        else {
            panic!("unexpected cancellation")
        };
        let vdf_rlp = encode_vdf_sortition_payload(&payload);
        let verified = rustaxa_vdf::sortition::verify_legacy_vdf_sortition(
            launch.sortition_params.into(),
            &key,
            &vdf_rlp,
            &launch.vrf_input,
            &launch.vdf_message,
            launch.vote_count,
            launch.max_vote_count,
        )?;
        assert_eq!(
            verified.status,
            rustaxa_vdf::sortition::LEGACY_SORTITION_STATUS_VALID
        );
        dag.lock_dag()?
            .state
            .add_block(crate::dag::DagManagerBlock {
                hash: H256::repeat_byte(2),
                pivot: launch.frontier_pivot,
                tips: Vec::new(),
                level: launch.proposal_level,
                difficulty: 3,
            })?;
        if remove {
            assert!(dag.lock_transaction()?.queue.erase(tx.hash));
        }
        if advance {
            let mut batch = storage.create_write_batch();
            storage.batch_put_raw(
                &mut batch,
                rustaxa_storage::Column::FinalChainMeta,
                &crate::final_chain::FinalChain::DB_META_LAST_NUMBER.to_le_bytes(),
                &1_u64.to_le_bytes(),
            )?;
            storage.commit_write_batch_with_sync(batch, true)?;
            assert_ne!(chain.last_block_number()?, launch.last_finalized_period);
        }
        let result = dag.complete_verified_proof(
            id,
            &launch,
            DagProposerVdfProofReport {
                proof_ok: true,
                vdf_rlp,
            },
            &chain,
            address,
            key,
        )?;
        if remove || advance {
            assert_eq!(
                result.reason_code,
                crate::dag::DAG_PROPOSER_REASON_STALE_OBSERVATION
            );
            assert!(!dag.abort_proposer_session(id)?);
        } else {
            assert_eq!(result.action, DagProposerSessionAction::SignBlock);
            assert_eq!(result.frontier_pivot, launch.frontier_pivot);
            assert!(dag.abort_proposer_session(id)?);
        }
    }
    Ok(())
}
