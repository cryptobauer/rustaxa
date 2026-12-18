//! Binds native egress plans and acknowledgments to exact socket sessions.

use rustaxa_consensus::network::service::*;

use super::*;

use rustaxa_types::validator_signals::network::RelayTiming;

impl Worker {
    pub(super) fn gossip_transactions(&mut self) -> Result<()> {
        for lane in [5, 6] {
            if !self
                .peers
                .values()
                .any(|state| state.lane == lane && state.ready)
            {
                continue;
            }
            let source = self.egress_id()?;
            self.plan_egress(NetworkEgressPrepareRequest {
                family: NETWORK_EGRESS_FAMILY_TRANSACTION_GOSSIP,
                transport_lane: lane,
                source_payload_id: source,
                source_peer_id: [0; 64],
                rebroadcast: false,
                object_hash: [0; 32],
                payload_bytes: Vec::new(),
                related_payload_bytes: Vec::new(),
            })?;
        }
        Ok(())
    }

    pub(super) fn egress_id(&mut self) -> Result<u64> {
        let source = self.next_egress_id;
        self.next_egress_id = source.checked_add(1).context("egress IDs exhausted")?;
        Ok(source)
    }

    pub(super) fn source_targets(&self, peer: &PeerRef) -> BTreeMap<NodeId, PeerRef> {
        BTreeMap::from([(peer.node, peer.clone())])
    }

    pub(super) fn plan_egress(&mut self, request: NetworkEgressPrepareRequest) -> Result<()> {
        let source = request.source_payload_id;
        let failed = self.execute_egress(request, false)?;
        ensure!(
            failed == 0,
            "{failed} network effect(s) failed for {source}"
        );
        Ok(())
    }

    pub(super) fn plan_relay(&mut self, request: NetworkEgressPrepareRequest) -> Result<()> {
        let stage = self.start_packet_stage(
            "native_handler",
            "relay_planner",
            self.packet_observation.handler,
        );
        self.packet_observation.relay = stage;
        let result = self.execute_egress(request, true).map(|_| ());
        self.packet_observation.relay = None;
        self.end_packet_stage(
            stage,
            if result.is_ok() {
                "relay_plan_processed"
            } else {
                "relay_plan_failed"
            },
        );
        result
    }

    fn execute_egress(&mut self, request: NetworkEgressPrepareRequest, relay: bool) -> Result<u64> {
        let lane = request.transport_lane;
        let source = request.source_payload_id;
        let preparation = if request.family == NETWORK_EGRESS_FAMILY_TRANSACTION_GOSSIP
            && request.payload_bytes.is_empty()
        {
            let knowledge = self
                .peers
                .values()
                .filter(|s| {
                    s.ready
                        && !s.syncing
                        && (lane == 0 || s.lane == lane)
                        && self.socket.is_live(&s.session)
                })
                .map(|s| &s.known[0].hashes)
                .collect::<Vec<_>>();
            self.client.prepare_periodic_gossip(request, &knowledge)?
        } else {
            self.client.prepare_egress(request)?
        };
        let mut targets = BTreeMap::new();
        let mut peers = Vec::new();
        for (node, state) in &self.peers {
            if !state.ready
                || (lane != 0 && state.lane != lane)
                || !self.socket.is_live(&state.session)
            {
                continue;
            }
            targets.insert(*node, state.session.clone());
            peers.push(NetworkEgressPeerSnapshot {
                transport_lane: state.lane,
                peer_id: node.0.0,
                syncing: state.syncing,
                known_probe_ids: preparation
                    .probes
                    .iter()
                    .filter(|probe| state.knows(probe.object_kind, &probe.object_hash))
                    .map(|probe| probe.probe_id)
                    .collect(),
                pbft_chain_size: state.chain_size,
                dag_level: state.dag_level,
                is_light_node: state.light_node,
                light_node_history: state.light_history,
            });
        }
        let planned = self.client.plan_egress(NetworkEgressPlanRequest {
            token: preparation.token,
            peers,
        });
        let decision = match planned {
            Ok(decision) => decision,
            Err(error) => {
                let _ = self.client.cancel_egress(preparation.token);
                return Err(error);
            }
        };
        let mut failed = 0;
        let lanes: &[_] = if lane == 0 {
            &[5, 6]
        } else {
            std::slice::from_ref(&lane)
        };
        for lane in lanes {
            let result = self.drain_effects_with_batch(*lane, source, &targets, None, relay);
            if relay {
                self.deferred_relays.finish_plan(*lane, source);
            }
            failed += result?;
        }
        ensure!(
            decision.status == NETWORK_INGRESS_STATUS_ACCEPTED,
            "egress plan failed: {}",
            decision.error_code
        );
        Ok(failed)
    }

    pub(super) fn drain_effects(
        &mut self,
        lane: u32,
        source: u64,
        targets: &BTreeMap<NodeId, PeerRef>,
    ) -> Result<()> {
        self.drain_effects_count(lane, source, targets).map(|_| ())
    }

    pub(super) fn drain_dag_source_effects(
        &mut self,
        lane: u32,
        payload_id: u64,
        peer: &PeerRef,
    ) -> Result<()> {
        #[cfg(feature = "packet_pipeline_bench")]
        if let Some(outcomes) = self.benchmark_outcomes.as_mut() {
            outcomes.dag_source_active = true;
        }
        let result = self.drain_effects(lane, payload_id, &self.source_targets(peer));
        #[cfg(feature = "packet_pipeline_bench")]
        if let Some(outcomes) = self.benchmark_outcomes.as_mut() {
            outcomes.dag_source_active = false;
        }
        result
    }

    fn drain_effects_count(
        &mut self,
        lane: u32,
        source: u64,
        targets: &BTreeMap<NodeId, PeerRef>,
    ) -> Result<u64> {
        self.drain_effects_with_batch(lane, source, targets, None, false)
    }

    pub(super) fn drain_effects_with_batch(
        &mut self,
        lane: u32,
        source: u64,
        targets: &BTreeMap<NodeId, PeerRef>,
        mut first_batch: Option<NetworkEffectBatch>,
        relay: bool,
    ) -> Result<u64> {
        let (from, parent) = self.packet_observation.relay.map_or(
            ("native_handler", self.packet_observation.handler),
            |stage| ("relay_planner", Some(stage)),
        );
        let stage = self.start_packet_stage(from, "native_effects", parent);
        self.packet_observation.effects = stage;
        let result = self.execute_effects(lane, source, targets, &mut first_batch, relay);
        self.packet_observation.effects = None;
        let decision = match &result {
            Ok(0) => "effects_drained",
            Ok(_) => "effect_failed",
            Err(_) => "effect_drain_failed",
        };
        self.end_packet_stage(stage, decision);
        result
    }

    fn execute_effects(
        &mut self,
        lane: u32,
        source: u64,
        targets: &BTreeMap<NodeId, PeerRef>,
        first_batch: &mut Option<NetworkEffectBatch>,
        relay: bool,
    ) -> Result<u64> {
        let mut failed = 0;
        loop {
            let batch = match first_batch.take() {
                Some(batch) => batch,
                None => self.client.drain_work(lane, source, true, 128)?,
            };
            ensure!(
                batch.status == NETWORK_EFFECT_BATCH_STATUS_OK,
                "effect drain failed: {}",
                batch.error_code
            );
            if batch.effects.is_empty() {
                ensure!(
                    !batch.more_available || (relay && self.deferred_relays.waiting(lane, source)),
                    "no ready effect in source {source}"
                );
                return Ok(failed);
            }
            if relay && self.deferred_sync.active() {
                let (ready, overflow) = self.retain_busy_relays(batch.effects, targets);
                if !ready.is_empty() {
                    failed += self.execute_effect_batch(ready, targets)?;
                }
                if !overflow.is_empty() {
                    failed += self.execute_effect_batch(overflow, targets)?;
                }
            } else {
                failed += self.execute_effect_batch(batch.effects, targets)?;
            }
        }
    }

    pub(super) fn execute_effect_batch(
        &mut self,
        effects: Vec<NetworkEffect>,
        targets: &BTreeMap<NodeId, PeerRef>,
    ) -> Result<u64> {
        self.execute_and_acknowledge(effects.into_iter().map(|effect| (effect, None)), targets)
    }

    pub(super) fn execute_retained_relay(
        &mut self,
        effect: NetworkEffect,
        timing: Option<RelayTiming>,
        targets: &BTreeMap<NodeId, PeerRef>,
    ) -> Result<u64> {
        self.execute_and_acknowledge(std::iter::once((effect, timing)), targets)
    }

    fn execute_and_acknowledge(
        &mut self,
        effects: impl IntoIterator<Item = (NetworkEffect, Option<RelayTiming>)>,
        targets: &BTreeMap<NodeId, PeerRef>,
    ) -> Result<u64> {
        #[cfg(feature = "packet_pipeline_bench")]
        let mut writes = Vec::new();
        let results = effects
            .into_iter()
            .map(|(effect, relay)| {
                #[cfg(feature = "packet_pipeline_bench")]
                let write_started = self
                    .slow_peer_trace
                    .as_ref()
                    .and_then(|trace| trace.start(&effect));
                let result = self.execute_effect(&effect, targets, relay);
                #[cfg(feature = "packet_pipeline_bench")]
                if let Some(started) = write_started {
                    writes.push(started.complete(result.is_ok()));
                }
                to_effect_result(effect, result)
            })
            .collect();
        let failed = self.acknowledge_effect_results(results)?;
        #[cfg(feature = "packet_pipeline_bench")]
        if let Some(trace) = &self.slow_peer_trace {
            trace.acknowledge(writes);
        }
        Ok(failed)
    }

    pub(super) fn acknowledge_effect_results(
        &self,
        results: Vec<NetworkEffectResult>,
    ) -> Result<u64> {
        let count = results.len() as u64;
        let ack = self.client.report_effect_results(results)?;
        ensure!(
            ack.status == NETWORK_EFFECT_ACK_STATUS_ACCEPTED && ack.accepted_results == count,
            "effect acknowledgment rejected: {}",
            ack.error_code
        );
        Ok(ack.failed_results)
    }

    fn execute_effect(
        &mut self,
        effect: &NetworkEffect,
        targets: &BTreeMap<NodeId, PeerRef>,
        relay: Option<RelayTiming>,
    ) -> Result<()> {
        let node = NodeId::new(effect.peer_id);
        let peer = targets
            .get(&node)
            .context("effect has no matching session snapshot")?;
        if matches!(
            effect.kind,
            NETWORK_EFFECT_KIND_SEND_PACKET | NETWORK_EFFECT_KIND_REQUEST_SYNC
        ) {
            self.finish_sync_to_peer(peer)?;
        }
        if !self.socket.is_live(peer) {
            let packet_kind = match (effect.kind, effect.sync_kind) {
                (NETWORK_EFFECT_KIND_SEND_PACKET, _) => u8::try_from(effect.packet_kind)
                    .ok()
                    .and_then(|kind| PacketType::try_from(kind).ok()),
                (NETWORK_EFFECT_KIND_REQUEST_SYNC, NETWORK_SYNC_KIND_PBFT_CHAIN) => {
                    Some(PacketType::GetPbftSyncPacket)
                }
                (NETWORK_EFFECT_KIND_REQUEST_SYNC, NETWORK_SYNC_KIND_PBFT_NEXT_VOTES) => {
                    Some(PacketType::GetNextVotesSyncPacket)
                }
                _ => None,
            };
            if let Some(kind) = packet_kind {
                self.packet_observation
                    .expired_send(effect.source_payload_id, peer, kind);
            }
            anyhow::bail!("effect target session expired");
        }
        match effect.kind {
            NETWORK_EFFECT_KIND_MARK_PEER_KNOWN => {
                let state = self
                    .peers
                    .get_mut(&node)
                    .context("effect target has no peer state")?;
                ensure!(state.session == *peer, "effect target was replaced");
                state.mark_known(
                    effect.object_kind,
                    effect.object_hash,
                    self.transaction_cache_size,
                )?;
                #[cfg(feature = "packet_pipeline_bench")]
                if effect.object_kind == NETWORK_OBJECT_KIND_DAG_BLOCK
                    && let Some(outcomes) = self.benchmark_outcomes.as_mut()
                    && outcomes.dag_source_active
                {
                    outcomes.dag_source_known_effects += 1;
                }
                Ok(())
            }
            NETWORK_EFFECT_KIND_SEND_PACKET => {
                let kind = PacketType::try_from(u8::try_from(effect.packet_kind)?)?;
                if matches!(
                    kind,
                    PacketType::GetDagSyncPacket | PacketType::DagSyncPacket
                ) {
                    return self.send_dag_sync_effect(peer, kind, effect);
                }
                self.send_packet_with_relay_timing(
                    effect.source_payload_id,
                    peer,
                    kind,
                    &effect.payload_bytes,
                    relay,
                )
            }
            NETWORK_EFFECT_KIND_REQUEST_SYNC
                if effect.sync_kind == NETWORK_SYNC_KIND_PBFT_CHAIN =>
            {
                self.send_sync_effect(effect, peer)
            }
            NETWORK_EFFECT_KIND_REQUEST_SYNC
                if effect.sync_kind == NETWORK_SYNC_KIND_PBFT_NEXT_VOTES =>
            {
                self.send_packet_observed(
                    effect.source_payload_id,
                    peer,
                    PacketType::GetNextVotesSyncPacket,
                    &effect.payload_bytes,
                )
            }
            NETWORK_EFFECT_KIND_REPORT_PEER => {
                self.mark_malicious(peer);
                self.socket.mark_malicious(peer);
                Ok(())
            }
            NETWORK_EFFECT_KIND_DISCONNECT_PEER => {
                if self
                    .packet_observation
                    .source
                    .is_some_and(|(_, id)| id == effect.source_payload_id)
                {
                    self.disconnect_packet_peer(peer, USER_REASON);
                } else {
                    self.socket.disconnect(peer, USER_REASON);
                }
                Ok(())
            }
            NETWORK_EFFECT_KIND_CLEAR_PEER_SYNCING => {
                self.peers
                    .get_mut(&node)
                    .context("effect target has no peer state")?
                    .syncing = false;
                Ok(())
            }
            _ => anyhow::bail!("unexpected network effect kind {}", effect.kind),
        }
    }
}

pub(super) fn to_effect_result(effect: NetworkEffect, result: Result<()>) -> NetworkEffectResult {
    let (status, diagnostic) = match result {
        Ok(()) => (NETWORK_EFFECT_RESULT_STATUS_OK, String::new()),
        Err(error) => (NETWORK_EFFECT_RESULT_STATUS_FAILED, format!("{error:#}")),
    };
    NetworkEffectResult {
        effect_id: effect.effect_id,
        kind: effect.kind,
        peer_id: effect.peer_id,
        packet_kind: effect.packet_kind,
        object_kind: effect.object_kind,
        object_hash: effect.object_hash,
        status,
        diagnostic,
        admission_accepted: false,
        admission_already_present: false,
        admission_mark_vote_known: false,
        admission_gossip_vote: false,
        admission_report_slashing: false,
    }
}
