//! Thin CXX adapters for the blocking native consensus application runner.
//! This sole host caller converts exact carriers without retaining CXX references or secret keys.

mod external_evm;
mod ingress;

use external_evm::ExternalEvmPortAdapter;
pub(crate) use ingress::{
    consensus_network_ingest_dag_block_packet, consensus_network_ingest_dag_sync_packet,
    consensus_network_ingest_transaction_packet, consensus_network_submit_transaction,
    consensus_network_transaction_gas_price_bid,
};

use crate::application_host_bridge::application_host_ffi::*;
use crate::dag_transaction_service::BridgeConsensusApplication;
use crate::ffi::rustaxa_ffi::HostConsensusLiveStatus;
use anyhow::{bail, Result};
use rustaxa_consensus::{
    ConsensusEffectId, ConsensusProcessPort as NativeProcessPort, ConsensusRunReason,
    ConsensusSignReport, ConsensusSignRequest, ConsensusSigningPort as NativeSigningPort,
    ConsensusTransportReport, ConsensusVrfReport, ConsensusVrfRequest, ConsensusWaitOutcome,
    ConsensusWaitReport, ConsensusWaitRequest, EvmFinalizationRequest, GossipDagBlockRequest,
    GossipPillarVoteRequest, GossipVoteBundleRequest, GossipVoteRequest,
    ReportMaliciousPeerRequest,
};

struct ProcessPortAdapter<'a>(&'a ConsensusProcessPort);

impl rustaxa_consensus::ConsensusObserverPort for ProcessPortAdapter<'_> {
    fn observe(
        &self,
        request: &rustaxa_consensus::ConsensusObservationRequest,
    ) -> Result<rustaxa_consensus::ConsensusObservationReport> {
        let report = self.0.consensus_observe(&HostConsensusObservationRequest {
            effect_id: to_ffi_effect_id(request.effect_id),
            kind: request.kind,
            period: request.period,
            hash: request.hash,
            canonical_rlp: request.canonical_rlp.clone(),
        })?;
        Ok(rustaxa_consensus::ConsensusObservationReport {
            effect_id: to_native_effect_id(report.effect_id),
            succeeded: report.succeeded,
            error_code: report.error_code,
        })
    }
}

fn to_ffi_effect_id(id: ConsensusEffectId) -> HostEffectId {
    HostEffectId {
        generation: id.generation,
        sequence: id.sequence,
    }
}

fn to_native_effect_id(id: HostEffectId) -> ConsensusEffectId {
    ConsensusEffectId {
        generation: id.generation,
        sequence: id.sequence,
    }
}

fn to_native_transport_report(report: HostTransportReport) -> ConsensusTransportReport {
    ConsensusTransportReport {
        effect_id: to_native_effect_id(report.effect_id),
        succeeded: report.succeeded,
        error_code: report.error_code,
    }
}

impl NativeProcessPort for ProcessPortAdapter<'_> {
    fn now_millis(&self) -> u64 {
        self.0.consensus_now_millis()
    }

    fn unix_time_seconds(&self) -> u64 {
        self.0.consensus_unix_time_seconds()
    }

    fn wait(&self, request: &ConsensusWaitRequest) -> Result<ConsensusWaitReport> {
        let report = self.0.consensus_wait(&HostWaitRequest {
            effect_id: to_ffi_effect_id(request.effect_id),
            delay_ms: request.delay_ms,
        })?;
        let outcome = match report.outcome {
            0 => ConsensusWaitOutcome::Elapsed,
            1 => ConsensusWaitOutcome::Stopped,
            code => bail!("CONSENSUS_HOST_WAIT_INVALID_OUTCOME: {code}"),
        };
        Ok(ConsensusWaitReport {
            effect_id: to_native_effect_id(report.effect_id),
            outcome,
        })
    }

    fn stop_requested(&self, generation: u64) -> bool {
        self.0.consensus_stop_requested(generation)
    }
}

struct SigningPortAdapter<'a>(&'a ConsensusSignerPort);

impl NativeSigningPort for SigningPortAdapter<'_> {
    fn sign_digest(&self, request: &ConsensusSignRequest) -> Result<ConsensusSignReport> {
        let report = self.0.consensus_sign_digest(&HostSignRequest {
            effect_id: to_ffi_effect_id(request.effect_id),
            wallet_index: request.wallet_index,
            digest: request.digest,
        })?;
        Ok(ConsensusSignReport {
            effect_id: to_native_effect_id(report.effect_id),
            succeeded: report.succeeded,
            signature: report.signature,
            error_code: report.error_code,
        })
    }

    fn prove_vrf(&self, request: &ConsensusVrfRequest) -> Result<ConsensusVrfReport> {
        let report = self.0.consensus_prove_vrf(&HostVrfRequest {
            effect_id: to_ffi_effect_id(request.effect_id),
            wallet_index: request.wallet_index,
            message: request.message.clone(),
        })?;
        Ok(ConsensusVrfReport {
            effect_id: to_native_effect_id(report.effect_id),
            succeeded: report.succeeded,
            proof: report.proof,
            output: report.output,
            error_code: report.error_code,
        })
    }
}

struct TransportPortAdapter<'a>(&'a ConsensusTransportPort);

impl rustaxa_consensus::ConsensusTransportPort for TransportPortAdapter<'_> {
    fn gossip_vote(&self, request: &GossipVoteRequest) -> Result<ConsensusTransportReport> {
        let report = self.0.consensus_gossip_vote(&HostGossipVoteRequest {
            effect_id: to_ffi_effect_id(request.effect_id),
            vote_rlp: request.vote_rlp.clone(),
            proposed_block_rlp: request.proposed_block_rlp.clone(),
            rebroadcast: request.rebroadcast,
        })?;
        Ok(to_native_transport_report(report))
    }

    fn gossip_vote_bundle(
        &self,
        request: &GossipVoteBundleRequest,
    ) -> Result<ConsensusTransportReport> {
        let report = self
            .0
            .consensus_gossip_vote_bundle(&HostGossipVoteBundleRequest {
                effect_id: to_ffi_effect_id(request.effect_id),
                votes_bundle_rlp: request.votes_bundle_rlp.clone(),
                rebroadcast: request.rebroadcast,
            })?;
        Ok(to_native_transport_report(report))
    }

    fn gossip_pillar_vote(
        &self,
        request: &GossipPillarVoteRequest,
    ) -> Result<ConsensusTransportReport> {
        let report = self
            .0
            .consensus_gossip_pillar_vote(&HostGossipPillarVoteRequest {
                effect_id: to_ffi_effect_id(request.effect_id),
                pillar_vote_rlp: request.pillar_vote_rlp.clone(),
                rebroadcast: request.rebroadcast,
            })?;
        Ok(to_native_transport_report(report))
    }

    fn gossip_dag_block(
        &self,
        request: &GossipDagBlockRequest,
    ) -> Result<ConsensusTransportReport> {
        let report = self
            .0
            .consensus_gossip_dag_block(&HostGossipDagBlockRequest {
                effect_id: to_ffi_effect_id(request.effect_id),
                block_hash: request.block_hash,
                block_rlp: request.block_rlp.clone(),
            })?;
        Ok(to_native_transport_report(report))
    }

    fn transport_status(&self) -> rustaxa_consensus::ConsensusTransportStatus {
        let status = self.0.consensus_transport_status();
        rustaxa_consensus::ConsensusTransportStatus {
            available: status.available,
            packet_queue_over_limit: status.packet_queue_over_limit,
        }
    }

    fn report_malicious_peer(
        &self,
        request: &ReportMaliciousPeerRequest,
    ) -> Result<ConsensusTransportReport> {
        let report = self
            .0
            .consensus_report_malicious_peer(&HostMaliciousPeerRequest {
                effect_id: to_ffi_effect_id(request.effect_id),
                peer_id: request.peer_id,
                evidence_rlp: request.evidence_rlp.clone(),
            })?;
        Ok(to_native_transport_report(report))
    }
}

/// Runs one native generation against borrowed exact ports; native effect
/// validation/progression errors propagate without retaining host references.
pub fn consensus_application_run(
    application: &BridgeConsensusApplication,
    process: &ConsensusProcessPort,
    signer: &ConsensusSignerPort,
    transport: &ConsensusTransportPort,
    external_evm: &cxx::UniquePtr<ExternalEvmPort>,
) -> Result<ConsensusRunExit> {
    let process = ProcessPortAdapter(process);
    let signer = SigningPortAdapter(signer);
    let transport = TransportPortAdapter(transport);
    let exit = match &application.0 {
        crate::dag_transaction_service::ApplicationBackend::Historical(owner) => {
            let external_evm = ExternalEvmPortAdapter::required(external_evm)?;
            owner.run_consensus(&process, &signer, &transport, &external_evm, &process)?
        }
        crate::dag_transaction_service::ApplicationBackend::Production(owner) => {
            owner.run(&process, &signer, &transport, &process)?
        }
    };
    let reason = match exit.reason {
        ConsensusRunReason::Stopped => 0,
        ConsensusRunReason::Completed => 1,
    };
    Ok(ConsensusRunExit {
        generation: exit.generation,
        reason,
        error_code: String::new(),
    })
}

/// Executes one complete FinalChain task through the native application root.
pub fn consensus_application_finalize(
    application: &BridgeConsensusApplication,
    external_evm: &ExternalEvmPort,
    task: HostFinalChainFinalizeTask,
) -> Result<HostFinalChainFinalizeReport> {
    let application = application.0.historical()?;
    let external_evm = ExternalEvmPortAdapter(external_evm);
    let (previous_cert_vote_rlps, previous_cert_vote_weights) = task
        .previous_cert_votes
        .into_iter()
        .map(|vote| (vote.rlp, vote.weight))
        .unzip();
    let report = application.finalize_with_external_evm(
        EvmFinalizationRequest {
            effect_id: Default::default(),
            period_data_rlp: rustaxa_types::codec::rlp::period::encode_period_data(
                &task.pbft_block_rlp,
                &task.previous_cert_vote_bundle_rlp,
                &task.dag_block_bundle_rlp,
                task.transaction_rlps
                    .iter()
                    .map(|transaction| transaction.data.as_slice()),
            ),
            previous_cert_vote_rlps,
            previous_cert_vote_weights,
            finalized_dag_hashes: task
                .finalized_dag_hashes
                .into_iter()
                .map(|value| value.hash)
                .collect(),
            blocks_per_year: task.blocks_per_year,
            synchronous: true,
            anchor_block_rlp: task.anchor_block_rlp,
        },
        &external_evm,
    )?;
    Ok(HostFinalChainFinalizeReport {
        period: report.period.as_u64(),
        block_hash: report.block_hash,
        executed_dag_blocks: report.executed_dag_blocks,
        executed_transactions: report.executed_transactions,
        status: report.status,
        error_code: report.error_code,
    })
}

/// Recovers pending FinalChain publication before exposing the historical application.
pub fn consensus_application_recover_final_chain(
    application: &BridgeConsensusApplication,
    external_evm: &ExternalEvmPort,
) -> Result<HostFinalChainFinalizeReport> {
    let application = application.0.historical()?;
    let external_evm = ExternalEvmPortAdapter(external_evm);
    let report =
        rustaxa_consensus::initialize_and_recover_final_chain_application_state_at_joint_startup(
            application.final_chain_for_bridge(),
            &external_evm,
        )?;
    Ok(HostFinalChainFinalizeReport {
        period: report.period.as_u64(),
        block_hash: report.block_hash,
        executed_dag_blocks: report.executed_dag_block_count,
        executed_transactions: report.executed_transaction_count,
        status: report.status,
        error_code: report.error_code,
    })
}

/// Returns the application-root hot PBFT status without an executor snapshot.
pub fn consensus_application_live_status(
    application: &BridgeConsensusApplication,
) -> Result<HostConsensusLiveStatus> {
    use crate::dag_transaction_service::ApplicationBackend;
    let (status, vote_status) = match &application.0 {
        ApplicationBackend::Historical(owner) => (
            owner.consensus_live_status()?,
            owner.consensus_vote_status()?,
        ),
        ApplicationBackend::Production(owner) => {
            let query = owner.query_client();
            (
                query.consensus_live_status()?,
                query.consensus_vote_status()?,
            )
        }
    };
    Ok(HostConsensusLiveStatus {
        period: status.period,
        round: status.round,
        step: status.step,
        finalized_chain_size: status.finalized_chain_size,
        syncing_period: status.syncing_period,
        sync_queue_size: status.sync_queue_size,
        has_current_node_votes: vote_status.current_node_votes.is_some(),
        current_node_votes: vote_status.current_node_votes.unwrap_or_default(),
        has_total_eligible_votes: vote_status.total_eligible_votes.is_some(),
        total_eligible_votes: vote_status.total_eligible_votes.unwrap_or_default(),
    })
}
