//! Dispatches ready session packets to native owners.

use super::*;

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
        self.peers.insert(
            peer.node,
            PeerState {
                session: peer,
                lane: info.version.into(),
                ready: false,
                syncing: false,
                chain_size: 0,
                dag_level: 0,
                round: 0,
                address: info.remote_addr,
                light_node: false,
                light_history: 0,
                known: Default::default(),
                dag: Default::default(),
            },
        );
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
        let source = packet.source().clone();
        let kind = source.packet_type;
        let relevant = kind.allowed_during_deep_sync()
            || !self.query.pbft_sync_status(self.now_ms())?.deep_syncing;
        let allowed = relevant && self.socket.accepts(&source);
        let start = Instant::now();
        let result = packet
            .dispatch(|_| allowed, |source, payload| self.packet(source, payload))?
            .transpose();
        if allowed {
            self.socket.record_processing(&source.peer, start.elapsed());
        }
        if result.is_err() {
            self.socket.disconnect(&source.peer, USER_REASON);
        }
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
                self.socket.disconnect(&source.peer, BAD_PROTOCOL);
                Ok(())
            }
        }
    }

    fn status(&mut self, source: &PacketSource, payload: &[u8]) -> Result<()> {
        let state = self
            .peers
            .get(&source.peer.node)
            .context("status without a session")?;
        let local = self.query.consensus_live_status()?;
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
                peer_dag_synced: state.dag.synced(),
            })?;
        if report.disconnect_peer {
            if report.malicious && self.socket.is_live(&source.peer) {
                self.mark_malicious(&source.peer);
            }
            self.socket.disconnect(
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
            }
            let state = self
                .peers
                .get_mut(&source.peer.node)
                .expect("status session");
            state.ready |= report.initial;
            state.syncing = report.peer_syncing;
            state.chain_size = report.peer_pbft_chain_size;
            state.dag_level = report.peer_dag_level;
            state.round = report.peer_pbft_round;
            if report.initial {
                state.light_node = report.peer_is_light_node;
                state.light_history = report.peer_light_node_history;
            }
        }
        if report.request_pbft_sync {
            self.start_pbft_sync(source.capability_version, None)?;
        } else if report.request_pending_dag_blocks {
            self.request_pending_dag(&source.peer, source.packet_id)?;
        }
        if report.request_next_votes && self.socket.is_live(&source.peer) {
            self.socket.send(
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
        for transaction in report
            .transactions
            .iter()
            .filter(|member| member.observe_transaction)
        {
            self.observe(NetworkObservation::Transaction(
                transaction.submission.transaction_hash.0,
            ));
        }
        #[cfg(feature = "production_integration_test")]
        eprintln!(
            "RUST_TRANSACTION_REPORT lane={} source={} status={} admitted={} effects={}",
            source.capability_version,
            source.packet_id,
            report.decision.status,
            report
                .transactions
                .iter()
                .filter(|member| member.submission.accepted)
                .count(),
            report.decision.queued_effect_count,
        );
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
            self.socket.disconnect(&source.peer, USER_REASON);
        }
        Ok(())
    }
}
