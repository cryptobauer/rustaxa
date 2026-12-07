//! Routes network operations through the production application owner.

use super::*;

impl BoundConsensusApplication {
    /// Returns pending and outstanding native effects for the socket benchmark.
    #[cfg(feature = "packet_pipeline_bench")]
    #[doc(hidden)]
    pub fn benchmark_effect_counts(&self) -> Result<(usize, usize)> {
        let _action = self.source.mutation()?;
        self.core.pbft.network_service().benchmark_effect_counts()
    }

    /// Authorizes a benchmark vote for synchronous egress.
    #[cfg(feature = "packet_pipeline_bench")]
    #[doc(hidden)]
    pub fn with_benchmark_vote_egress<T>(
        &self,
        vote: &crate::GossipVoteRequest,
        send: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let generation = self.source.read()?.generation;
        let packet = ProposalEgressPacket::Vote(vote.clone(), None);
        let lease = self
            .source
            .begin_proposal_egress(generation, packet)?
            .context("Benchmark proposal lease expired")?;
        let sent = send()?;
        ensure!(
            lease.finish()?.complete,
            "Incomplete benchmark proposal egress"
        );
        Ok(sent)
    }

    #[doc(hidden)]
    pub fn network_drain_work(
        &self,
        transport_lane: u32,
        source_payload_id: u64,
        source_scoped: bool,
        budget: u32,
    ) -> Result<NetworkEffectBatch> {
        let action = self.source.mutation()?;
        let batch = match self.source.authorize_proposal_egress_drain(
            transport_lane,
            source_payload_id,
            source_scoped,
        ) {
            Some(true) => self.core.pbft.network_service().drain_proposal_egress(
                transport_lane,
                source_payload_id,
                budget,
            )?,
            Some(false) => {
                self.core
                    .pbft
                    .network_service()
                    .cancel_proposal_egress_effects(transport_lane, source_payload_id)?;
                bail!("PRODUCTION_PROPOSAL_EGRESS_DRAIN_STALE");
            }
            None => self.core.network_api.drain_work(
                transport_lane,
                source_payload_id,
                source_scoped,
                budget,
            )?,
        };
        self.source.note_proposal_egress_drain(
            action.generation(),
            transport_lane,
            source_payload_id,
            source_scoped,
            &batch,
        );
        Ok(batch)
    }
    /// Drains known-peer effects for a relay, even when its source ID matches the active proposal lease.
    #[doc(hidden)]
    pub fn network_drain_relay_followups(
        &self,
        lane: u32,
        source: u64,
        budget: u32,
    ) -> Result<NetworkEffectBatch> {
        let _action = self.source.mutation()?;
        self.core
            .pbft
            .network_service()
            .drain_relay_followups(lane, source, budget)
    }

    #[doc(hidden)]
    pub fn network_report_effect_results(
        &self,
        results: Vec<NetworkEffectResult>,
    ) -> Result<NetworkEffectAck> {
        let _action = self.source.mutation()?;
        let ids: Vec<_> = results.iter().map(|result| result.effect_id).collect();
        let ack = self.core.network_api.report_effect_results(results)?;
        self.source.note_proposal_egress_acknowledgement(&ids, &ack);
        Ok(ack)
    }
    #[doc(hidden)]
    pub fn network_begin_pbft_sync(
        &self,
        request: NetworkPbftSyncStartRequest,
    ) -> Result<NetworkPbftSyncStartOutcome> {
        let _action = self.source.mutation()?;
        self.core.network_api.begin_pbft_sync(request)
    }
    #[doc(hidden)]
    pub fn network_ingest_status_packet(
        &self,
        request: NetworkStatusPacketRequest<'_>,
    ) -> Result<NetworkStatusPacketReport> {
        let _action = self.source.mutation()?;
        self.core.network_api.ingest_status_packet(request)
    }
    #[doc(hidden)]
    pub fn network_build_status_packet(
        &self,
        request: NetworkStatusPacketBuildRequest,
    ) -> Result<NetworkStatusPacketBuildOutcome> {
        let _action = self.source.mutation()?;
        self.core.network_api.build_status_packet(request)
    }
    #[doc(hidden)]
    pub fn network_apply_pbft_sync_command(
        &self,
        request: NetworkPbftSyncCommandRequest,
    ) -> Result<NetworkPbftSyncCommandOutcome> {
        let _action = self.source.mutation()?;
        self.core.network_api.apply_pbft_sync_command(request)
    }
    #[doc(hidden)]
    pub fn network_request_pending_dag_blocks(
        &self,
        transport_lane: u32,
        source_payload_id: u64,
        facts: NetworkPendingDagBlocksRequestFacts,
    ) -> Result<NetworkIngressDecision> {
        let _action = self.source.mutation()?;
        self.core
            .network_api
            .request_pending_dag_blocks(transport_lane, source_payload_id, facts)
    }
    /// Admits a PBFT vote packet under the application mutation guard.
    #[doc(hidden)]
    pub fn network_ingest_pbft_vote_packet(
        &self,
        request: NetworkConsensusPacketRequest<impl AsRef<[u8]>>,
        slashing_submitters: &[SlashingSubmitterIdentity],
    ) -> Result<NetworkVotePacketReport> {
        self.network_ingest_pbft_vote_packet_observed(request, slashing_submitters, None)
    }

    #[doc(hidden)]
    pub fn network_ingest_pbft_vote_packet_observed(
        &self,
        mut request: NetworkConsensusPacketRequest<impl AsRef<[u8]>>,
        slashing_submitters: &[SlashingSubmitterIdentity],
        observe: Option<&mut dyn FnMut(u64, [u8; 32])>,
    ) -> Result<NetworkVotePacketReport> {
        let _action = self.source.mutation()?;
        let live = self.core.pbft.manager_snapshot();
        (
            request.current_period,
            request.current_round,
            request.current_step,
        ) = (live.period, live.round, live.step);
        self.core.network_api.ingest_pbft_vote_packet_observed(
            request,
            slashing_submitters,
            observe,
        )
    }
    /// Admits a PBFT vote bundle under the application mutation guard.
    #[doc(hidden)]
    pub fn network_ingest_pbft_votes_bundle_packet(
        &self,
        request: NetworkConsensusPacketRequest<impl AsRef<[u8]>>,
        slashing_submitters: &[SlashingSubmitterIdentity],
    ) -> Result<NetworkVotePacketReport> {
        self.network_ingest_pbft_votes_bundle_packet_observed(request, slashing_submitters, None)
    }

    #[doc(hidden)]
    pub fn network_ingest_pbft_votes_bundle_packet_observed(
        &self,
        mut request: NetworkConsensusPacketRequest<impl AsRef<[u8]>>,
        slashing_submitters: &[SlashingSubmitterIdentity],
        observe: Option<&mut dyn FnMut(u64, [u8; 32])>,
    ) -> Result<NetworkVotePacketReport> {
        let _action = self.source.mutation()?;
        let live = self.core.pbft.manager_snapshot();
        (
            request.current_period,
            request.current_round,
            request.current_step,
        ) = (live.period, live.round, live.step);
        self.core
            .network_api
            .ingest_pbft_votes_bundle_packet_observed(request, slashing_submitters, observe)
    }
    /// Admits a pillar vote packet under the application mutation guard.
    #[doc(hidden)]
    pub fn network_ingest_pillar_vote_packet(
        &self,
        request: NetworkConsensusPacketRequest<impl AsRef<[u8]>>,
    ) -> Result<NetworkVotePacketReport> {
        let _action = self.source.mutation()?;
        self.core.network_api.ingest_pillar_vote_packet(request)
    }
    /// Admits a pillar vote bundle under the application mutation guard.
    #[doc(hidden)]
    pub fn network_ingest_pillar_votes_bundle_packet(
        &self,
        request: NetworkConsensusPacketRequest<impl AsRef<[u8]>>,
    ) -> Result<NetworkVotePacketReport> {
        let _action = self.source.mutation()?;
        self.core
            .network_api
            .ingest_pillar_votes_bundle_packet(request)
    }
    /// Serves a borrowed get-next-votes request under the application mutation guard.
    /// Propagates errors from the guard or network service.
    #[doc(hidden)]
    pub fn network_ingest_pbft_next_votes_bundle_request(
        &self,
        request: NetworkPbftNextVotesBundlePacketRequest<'_>,
    ) -> Result<NetworkIngressDecision> {
        let _action = self.source.mutation()?;
        self.core
            .network_api
            .ingest_pbft_next_votes_bundle_request(request)
    }
    /// Serves a pillar-vote bundle request under the application mutation guard.
    /// Propagates errors from the guard or network service.
    #[doc(hidden)]
    pub fn network_ingest_pillar_votes_bundle_request(
        &self,
        request: NetworkGetPillarVotesBundlePacketRequest<impl AsRef<[u8]>>,
    ) -> Result<NetworkIngressDecision> {
        let _action = self.source.mutation()?;
        self.core
            .network_api
            .ingest_pillar_votes_bundle_request(request)
    }
    /// Serves a get-PBFT-sync request under the application mutation guard.
    /// Propagates errors from the guard or network service.
    #[doc(hidden)]
    pub fn network_ingest_get_pbft_sync_request(
        &self,
        request: NetworkGetPbftSyncRequest<impl AsRef<[u8]>>,
    ) -> Result<NetworkIngressDecision> {
        let _action = self.source.mutation()?;
        self.core.network_api.ingest_get_pbft_sync_request(request)
    }
    /// Stages synthetic period data on a fresh database for the authenticated socket benchmark.
    #[cfg(feature = "packet_pipeline_bench")]
    #[doc(hidden)]
    pub fn stage_benchmark_sync_data(&self, period_data: &[u8]) -> Result<()> {
        let _action = self.source.mutation()?;
        let period = self.core.storage.period();
        ensure!(
            period.data_raw(0)?.is_empty(),
            "Socket benchmark requires an empty genesis period row"
        );
        period.write(0, period_data)
    }

    #[doc(hidden)]
    pub fn network_ingest_pbft_blocks_bundle(
        &self,
        packet_rlp: &[u8],
        source_payload_id: u64,
    ) -> Result<NetworkIngressDecision> {
        self.network_ingest_pbft_blocks_bundle_observed(packet_rlp, source_payload_id, None)
    }

    #[doc(hidden)]
    pub fn network_ingest_pbft_blocks_bundle_observed(
        &self,
        packet_rlp: &[u8],
        source_payload_id: u64,
        observe: Option<&mut dyn FnMut(u64, [u8; 32])>,
    ) -> Result<NetworkIngressDecision> {
        let _action = self.source.mutation()?;
        self.core.network_api.ingest_pbft_blocks_bundle_observed(
            packet_rlp,
            source_payload_id,
            observe,
        )
    }
    #[doc(hidden)]
    pub fn network_ingest_get_dag_sync_request(
        &self,
        mut context: NetworkGetDagSyncContext,
        request_rlp: &[u8],
        throttled_period: Option<u64>,
    ) -> Result<NetworkIngressDecision> {
        let _action = self.source.mutation()?;
        if let Some(period) = throttled_period {
            let local = self.core.pbft.application_status_snapshot()?;
            context.request_allowed &= local.finalized_chain_size > period;
        }
        self.core
            .network_api
            .ingest_get_dag_sync_request(context, request_rlp)
    }
    #[doc(hidden)]
    pub fn network_ingest_transaction_packet(
        &self,
        context: NetworkTransactionPacketContext,
        packet_rlp: &[u8],
    ) -> Result<NetworkTransactionPacketReport> {
        let mut accounts = TransactionPacketAccounts::new(&self.source)?;
        self.core
            .network_api
            .ingest_transaction_packet_with_accounts(context, packet_rlp, &mut accounts)
    }

    #[cfg(feature = "production_integration_test")]
    #[doc(hidden)]
    pub fn integration_ingest_transaction_packet_observed(
        &self,
        context: NetworkTransactionPacketContext,
        packet_rlp: &[u8],
        member_admitted: impl FnMut(),
    ) -> Result<NetworkTransactionPacketReport> {
        let mut accounts = TransactionPacketAccounts::new(&self.source)?;
        self.core.network_api.ingest_transaction_packet_observed(
            context,
            packet_rlp,
            &mut accounts,
            member_admitted,
        )
    }
    /// Identifies the cache set for a signed fixture before the benchmark starts.
    #[cfg(feature = "packet_pipeline_bench")]
    pub fn transaction_verification_cache_set(&self, bytes: &[u8]) -> usize {
        self.core
            .ingress
            .transaction_verification_cache
            .set_index(bytes)
    }

    /// Returns a benchmark snapshot of this application's signed transaction cache.
    #[cfg(feature = "packet_pipeline_bench")]
    pub fn transaction_verification_cache_stats(
        &self,
    ) -> crate::consensus_application::TransactionVerificationCacheStats {
        self.core.ingress.transaction_verification_cache.stats()
    }
    #[doc(hidden)]
    pub fn network_ingest_dag_block_packet<E: ConsensusExecutionPort>(
        &self,
        context: NetworkDagBlockIngressContext,
        packet_rlp: &[u8],
        execution: &E,
    ) -> Result<NetworkDagBlockIngressReport> {
        self.network_ingest_dag_block_packet_observed(context, packet_rlp, execution, None)
    }
    #[doc(hidden)]
    pub fn network_ingest_dag_block_packet_observed<E: ConsensusExecutionPort>(
        &self,
        context: NetworkDagBlockIngressContext,
        packet_rlp: &[u8],
        execution: &E,
        mut trace: Option<&mut dyn DagIngressTrace>,
    ) -> Result<NetworkDagBlockIngressReport> {
        let _action = self.source.mutation()?;
        self.core
            .network_api
            .ingest_dag_block_packet_observed(context, packet_rlp, execution, &mut trace)
    }
    #[doc(hidden)]
    pub fn network_ingest_dag_sync_packet<E: ConsensusExecutionPort>(
        &self,
        context: NetworkDagBlockIngressContext,
        packet_rlp: &[u8],
        execution: &E,
    ) -> Result<NetworkDagSyncIngressReport> {
        self.network_ingest_dag_sync_packet_observed(context, packet_rlp, execution, None)
    }
    #[doc(hidden)]
    pub fn network_ingest_dag_sync_packet_observed<E: ConsensusExecutionPort>(
        &self,
        context: NetworkDagBlockIngressContext,
        packet_rlp: &[u8],
        execution: &E,
        mut trace: Option<&mut dyn DagIngressTrace>,
    ) -> Result<NetworkDagSyncIngressReport> {
        let _action = self.source.mutation()?;
        let period = self.core.final_chain.last_block_number_typed()?;
        self.core.network_api.ingest_dag_sync_packet_observed(
            context,
            packet_rlp,
            execution,
            Some(period.as_u64()),
            &mut trace,
        )
    }
    #[doc(hidden)]
    pub fn network_transaction_gas_price_bid(&self) -> Result<[u8; 32]> {
        let _action = self.source.mutation()?;
        self.core.network_api.transaction_gas_price_bid()
    }
    #[doc(hidden)]
    pub fn network_submit_transaction_from_native_state(
        &self,
        transaction_rlp: Vec<u8>,
    ) -> Result<PublicTransactionSubmissionReport> {
        let _action = self.source.mutation()?;
        self.core
            .network_api
            .submit_transaction_from_native_state(transaction_rlp)
    }
    #[doc(hidden)]
    pub fn network_prepare_egress(
        &self,
        request: NetworkEgressPrepareRequest,
    ) -> Result<NetworkEgressPreparation> {
        let _action = self.source.mutation()?;
        if !proposal_egress::requires_proposal_egress_lease(&request) {
            return self.core.network_api.prepare_egress(request);
        }
        self.source
            .authorize_proposal_egress_preparation(&request)?;
        let lane = request.transport_lane;
        self.core
            .pbft
            .network_service()
            .check_proposal_egress_slot(lane, request.source_payload_id)?;
        let prepared = self.core.network_api.prepare_egress(request)?;
        self.source
            .note_proposal_egress_preparation(prepared.token, lane)?;
        Ok(prepared)
    }
    #[doc(hidden)]
    pub fn network_plan_egress(
        &self,
        request: NetworkEgressPlanRequest,
    ) -> Result<NetworkIngressDecision> {
        let _action = self.source.mutation()?;
        if !self
            .core
            .pbft
            .network_service()
            .proposal_egress_token(request.token)?
        {
            return self.core.network_api.plan_egress(request);
        }
        self.source.authorize_proposal_egress_plan(request.token)?;
        let result = self
            .core
            .pbft
            .network_service()
            .plan_proposal_egress(request)?;
        self.source.note_proposal_egress_plan()?;
        Ok(result)
    }
    #[doc(hidden)]
    pub fn network_cancel_egress(&self, token: u64) -> Result<bool> {
        let _action = self.source.mutation()?;
        self.core.network_api.cancel_egress(token)
    }
    #[doc(hidden)]
    pub fn network_begin_pbft_sync_ingress(
        &self,
        packet_rlp: &[u8],
        source_payload_id: u64,
        source_peer_id: [u8; 64],
        sync_generation: u64,
        _slashing_submitters: Vec<SlashingSubmitterIdentity>,
    ) -> Result<PbftSyncIngressStep> {
        let _action = self.source.mutation()?;
        let correlation = self.core.pbft.network_service().admit_pbft_sync_source(
            crate::network_api::NetworkPbftSyncSourceRequest {
                peer_id: source_peer_id,
                source: crate::network_api::NETWORK_PBFT_SYNC_SOURCE_ACTIVE,
            },
        )?;
        if !correlation.accepted || correlation.generation != sync_generation {
            return Ok(PbftService::dropped_sync_ingress(
                source_payload_id,
                if correlation.accepted {
                    "PRODUCTION_PBFT_SYNC_GENERATION_CHANGED".into()
                } else {
                    correlation.error_code
                },
            ));
        }
        let submitters = self
            .core
            .runtime
            .slashing_submitters(&self.core.final_chain)?;
        self.core.network_api.begin_pbft_sync_ingress(
            packet_rlp,
            source_payload_id,
            source_peer_id,
            sync_generation,
            submitters,
        )
    }
    #[doc(hidden)]
    pub fn network_report_pbft_sync_ingress_slashing(
        &self,
        proof_hash: H256,
        transaction_inserted: bool,
        source: crate::pbft_service::PbftSyncIngressSource,
    ) -> Result<PbftSyncIngressStep> {
        let _action = self.source.mutation()?;
        let correlation = self.core.pbft.network_service().admit_pbft_sync_source(
            crate::network_api::NetworkPbftSyncSourceRequest {
                peer_id: source.peer_id,
                source: crate::network_api::NETWORK_PBFT_SYNC_SOURCE_ACTIVE,
            },
        )?;
        if !correlation.accepted || correlation.generation != source.generation {
            return Ok(PbftService::dropped_sync_ingress(
                source.payload_id,
                "PRODUCTION_PBFT_SYNC_GENERATION_CHANGED",
            ));
        }
        self.core.network_api.report_pbft_sync_ingress_slashing(
            proof_hash,
            transaction_inserted,
            source,
        )
    }
    #[doc(hidden)]
    pub fn network_report_verified_vote_slashing_transaction_submission(
        &self,
        proof_hash: H256,
        transaction_inserted: bool,
    ) -> Result<bool> {
        let _action = self.source.mutation()?;
        self.core
            .network_api
            .report_verified_vote_slashing_transaction_submission(proof_hash, transaction_inserted)
    }
}
