//! Dispatches ready session packets to native owners.

use super::*;
use rustaxa_network::telemetry::{PacketObjectReference, PacketOutcome, packet_class};
use rustaxa_storage::StorageCoordinationError;
use rustaxa_types::validator_signals::network::{OwnerTiming, sample_packet, with_packet_dispatch};

impl Worker {
    pub(super) fn open(&mut self, peer: PeerRef, info: SessionInfo) -> Result<()> {
        if self.blacklist.get(&peer.node).is_some_and(|since| {
            self.blacklist_timeout.is_zero()
                || since.elapsed().as_secs() <= self.blacklist_timeout.as_secs()
        }) {
            self.socket.disconnect(&peer, USER_REASON);
            return Ok(());
        }
        let packet = self
            .status_packet(true)
            .and_then(|payload| self.socket.send(&peer, PacketType::StatusPacket, &payload));
        if let Err(error) = packet {
            self.socket.disconnect(&peer, USER_REASON);
            return Err(error);
        }
        let replaced = self.peers.insert(
            peer.node,
            PeerState {
                session: peer,
                lane: info.version.into(),
                ready: false,
                syncing: false,
                chain_size: 0,
                advertised_period: None,
                dag_level: 0,
                round: 0,
                address: info.remote_addr,
                light_node: false,
                light_history: 0,
                known: Default::default(),
                dag: super::dag::PeerDagState::new(info.peer_supports_period_dag_repair),
            },
        );
        if let Some(state) = replaced {
            state.dag.observe_disconnected();
            self.update_dag_repair_age();
        }
        Ok(())
    }

    fn status_packet(&self, initial: bool) -> Result<Vec<u8>> {
        let local = self.query.consensus_live_status()?;
        let report = self
            .client
            .build_status_packet(NetworkStatusPacketBuildRequest {
                initial,
                local_pbft_chain_size: local.finalized_chain_size,
                local_pbft_round: local.round,
                local_dag_level: self.query.dag_live_status()?.max_level,
            })?;
        ensure!(
            report.status == 0,
            "native status build failed: {}",
            report.error_code
        );
        Ok(report.packet_rlp)
    }

    pub(super) fn broadcast_status(&mut self) -> Result<()> {
        if self.peers.is_empty() {
            return Ok(());
        }
        let packet = self.status_packet(false)?;
        for state in self.peers.values().filter(|state| state.ready) {
            let _ = self
                .socket
                .send(&state.session, PacketType::StatusPacket, &packet);
        }
        Ok(())
    }

    pub(super) fn dispatch(&mut self, packet: NetworkEvent) -> Result<()> {
        let id = packet.source().packet_id;
        if sample_packet(id) {
            let class = packet_class(packet.source().packet_type);
            with_packet_dispatch(class, id, || self.dispatch_packet(packet))
        } else {
            self.dispatch_packet(packet)
        }
    }

    fn dispatch_packet(&mut self, mut packet: NetworkEvent) -> Result<()> {
        let source = packet.source().clone();
        let kind = source.packet_type;
        self.packet_observation.capture = packet.take_capture();
        self.packet_observation.signal = packet.take_dispatch_signal();
        self.packet_observation.source = self
            .observers
            .packets
            .as_ref()
            .map(|_| (source.peer.session, source.packet_id));
        self.packet_observation.dispatch = self.start_packet_stage("scheduler", "dispatcher", None);
        let relevant = if kind.allowed_during_deep_sync() {
            true
        } else {
            match self.query.pbft_sync_status(self.now_ms()) {
                Ok(status) => !status.deep_syncing,
                Err(error) => {
                    OwnerTiming::dispatch_query_failed();
                    self.finish_packet_observation(&source, PacketOutcome::DispatchQueryError);
                    return Err(error);
                }
            }
        };
        let allowed = relevant && self.socket.accepts(&source);
        let start = Instant::now();
        let result = packet.dispatch(
            |_| allowed,
            |source, payload| {
                let stage = self.start_packet_stage(
                    "dispatcher",
                    "native_handler",
                    self.packet_observation.dispatch,
                );
                self.packet_observation.handler = stage;
                let result = self.packet(source, payload);
                let outcome = if result.is_ok() {
                    self.packet_observation
                        .outcome
                        .unwrap_or(PacketOutcome::DomainAccepted)
                } else {
                    PacketOutcome::HandlerError
                };
                self.end_packet_stage(stage, outcome.label());
                self.packet_observation.handler = None;
                result
            },
        );
        let result = match result {
            Ok(result) => result.transpose(),
            Err(error) => {
                self.finish_packet_observation(&source, PacketOutcome::PayloadError);
                return Err(error.into());
            }
        };
        if allowed {
            self.socket.record_processing(&source.peer, start.elapsed());
        }
        if result.is_err() {
            self.disconnect_packet_peer(&source.peer, USER_REASON);
        }
        let outcome = if !relevant {
            PacketOutcome::DispatchDeepSync
        } else if !allowed {
            PacketOutcome::DispatchSession
        } else if result.is_err() {
            PacketOutcome::HandlerError
        } else {
            self.packet_observation
                .outcome
                .unwrap_or(PacketOutcome::DomainAccepted)
        };
        self.finish_packet_observation(&source, outcome);
        result.map(|_| ())
    }

    fn packet(&mut self, source: &PacketSource, payload: &[u8]) -> Result<()> {
        match source.packet_type {
            PacketType::StatusPacket => self.status(source, payload),
            PacketType::TransactionPacket => self.transactions(source, payload),
            PacketType::DagBlockPacket
            | PacketType::DagSyncPacket
            | PacketType::GetDagSyncPacket => self.dag_packet(source, payload),
            PacketType::VotePacket
            | PacketType::GetNextVotesSyncPacket
            | PacketType::VotesBundlePacket
            | PacketType::PillarVotePacket
            | PacketType::GetPillarVotesBundlePacket
            | PacketType::PillarVotesBundlePacket => self.vote_packet(source, payload),
            PacketType::GetPbftSyncPacket | PacketType::PbftSyncPacket => {
                self.pbft_packet(source, payload)
            }
            PacketType::PbftBlocksBundlePacket if source.capability_version == 6 => {
                self.pbft_packet(source, payload)
            }
            _ => {
                self.observe_packet_outcome(PacketOutcome::Unsupported);
                self.disconnect_packet_peer(&source.peer, BAD_PROTOCOL);
                Ok(())
            }
        }
    }

    fn status(&mut self, source: &PacketSource, payload: &[u8]) -> Result<()> {
        let state = self
            .peers
            .get(&source.peer.node)
            .context("status without a session")?;
        let local = match self.query.consensus_live_status() {
            Err(error)
                if state.ready
                    && error.downcast_ref::<StorageCoordinationError>()
                        == Some(&StorageCoordinationError::ReadUnavailable) =>
            {
                self.observe_packet_outcome(PacketOutcome::DispatchQueryError);
                tracing::debug!(target: "rustaxa::network", event = "peer_status_skipped",
                    peer = %format_args!("{:#x}", source.peer.node.0),
                    session = source.peer.session.0,
                    "Skipped peer status while the local storage read was busy");
                return Ok(());
            }
            result => result?,
        };
        let report = self
            .client
            .ingest_status_packet(NetworkStatusPacketRequest {
                peer_id: source.peer.node.0.0,
                peer_session_id: source.peer.session.0,
                packet_rlp: payload,
                source_peer_ready: state.ready,
                local_pbft_synced_period: local.syncing_period,
                local_pbft_period: local.period,
                local_pbft_round: local.round,
                peer_dag_synced: !state.dag.needs_sync_on_status(local.finalized_chain_size),
            })?;
        self.observe_packet_outcome(if report.disconnect_peer {
            PacketOutcome::StatusRejected
        } else if report.accept_peer {
            PacketOutcome::DomainAccepted
        } else {
            PacketOutcome::DomainIgnored
        });
        if report.disconnect_peer {
            if report.malicious && self.socket.is_live(&source.peer) {
                self.mark_malicious(&source.peer);
            }
            self.disconnect_packet_peer(
                &source.peer,
                if report.malicious {
                    BAD_PROTOCOL
                } else {
                    USER_REASON
                },
            );
            return Ok(());
        }
        if report.accept_peer {
            if report.initial {
                self.socket.mark_ready(&source.peer)?;
                self.peer_log.admit(Instant::now());
            }
            let state = self
                .peers
                .get_mut(&source.peer.node)
                .expect("status session");
            state.ready |= report.initial;
            state.syncing = report.peer_syncing;
            state.chain_size = report.peer_pbft_chain_size;
            if self.sync_metrics.is_some() || self.observers.enabled() {
                state.advertised_period = Some(report.peer_pbft_chain_size);
            }
            state.dag_level = report.peer_dag_level;
            state.round = report.peer_pbft_round;
            if report.initial {
                state.light_node = report.peer_is_light_node;
                state.light_history = report.peer_light_node_history;
            }
            if report.request_pending_dag_blocks && state.dag.repair_due(local.finalized_chain_size)
            {
                state.dag.reset_synced(local.finalized_chain_size);
            }
        }
        if report.request_pbft_sync {
            self.start_pbft_sync(source.capability_version, Some(source.packet_id))?;
        } else if report.request_pending_dag_blocks {
            self.request_pending_dag(&source.peer, source.packet_id)?;
        }
        if report.request_next_votes && self.socket.is_live(&source.peer) {
            self.send_packet_observed(
                source.packet_id,
                &source.peer,
                PacketType::GetNextVotesSyncPacket,
                &report.next_votes_request_rlp,
            )?;
        }
        Ok(())
    }

    fn transactions(&mut self, source: &PacketSource, payload: &[u8]) -> Result<()> {
        let report = self.client.ingest_transaction_packet(
            NetworkTransactionPacketContext {
                transport_lane: source.capability_version,
                peer_id: source.peer.node.0.0,
                source_payload_id: source.packet_id,
            },
            payload,
        )?;
        #[cfg(feature = "packet_pipeline_bench")]
        if let Some(outcomes) = self.benchmark_outcomes.as_mut() {
            outcomes.record_transaction_members(&report.transactions);
        }
        if let Some(capture) = self.packet_observation.capture_for(source) {
            for member in &report.transactions {
                capture.record_reference(PacketObjectReference::Transaction(
                    member.submission.transaction_hash.0,
                ));
            }
            for &hash in &report.extra_transaction_hashes {
                capture.record_reference(PacketObjectReference::Transaction(hash));
            }
        }
        self.observe_native_decision(report.decision.status);
        for transaction in report
            .transactions
            .iter()
            .filter(|member| member.observe_transaction)
        {
            self.observe(NetworkObservation::Transaction(
                transaction.submission.transaction_hash.0,
            ));
        }
        let targets = BTreeMap::from([(source.peer.node, source.peer.clone())]);
        self.drain_effects(
            source.capability_version,
            report.decision.payload_id,
            &targets,
        )?;
        if matches!(
            report.decision.status,
            NETWORK_INGRESS_STATUS_TRANSACTION_PACKET_MALFORMED
                | NETWORK_INGRESS_STATUS_TRANSACTION_PACKET_TOO_LARGE
                | NETWORK_INGRESS_STATUS_TRANSACTION_REJECTED
        ) && self.socket.is_live(&source.peer)
        {
            self.mark_malicious(&source.peer);
            self.disconnect_packet_peer(&source.peer, USER_REASON);
        }
        Ok(())
    }
}
