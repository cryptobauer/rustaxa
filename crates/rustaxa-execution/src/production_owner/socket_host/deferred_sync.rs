//! Completes native sync responses one ordered socket write at a time.

use rustaxa_consensus::network::service::*;
use rustaxa_network::{host::MAX_DEFERRED_SYNC_WRITES, transport::PACKET_LIMIT};

use super::{effects::to_effect_result, *};

const MAX_RESPONSE_BYTES: usize = 128 * 1024 * 1024;
const MIN_DEFERRED_PACKET_SIZE: usize = 256 * 1024;

#[derive(Default)]
pub(super) struct Responses(BTreeMap<NodeId, Response>);

struct Response {
    peer: PeerRef,
    effects: VecDeque<NetworkEffect>,
    charged_bytes: usize,
    write: Option<PendingWrite>,
}

struct PendingWrite {
    effect: NetworkEffect,
    #[cfg(feature = "packet_pipeline_bench")]
    trace: Option<slow_peer_benchmark::WriteStart>,
}

impl Responses {
    pub(super) fn active(&self) -> bool {
        !self.0.is_empty()
    }

    pub(super) fn contains(&self, peer: &PeerRef) -> bool {
        self.0
            .get(&peer.node)
            .is_some_and(|response| response.peer == *peer)
    }

    fn available_bytes(&self) -> usize {
        MAX_RESPONSE_BYTES
            - self
                .0
                .values()
                .map(|response| response.charged_bytes)
                .sum::<usize>()
    }
}

impl Worker {
    pub(super) fn send_sync_response(
        &mut self,
        source: &PacketSource,
        payload_id: u64,
    ) -> Result<()> {
        let targets = self.source_targets(&source.peer);
        let lane = source.capability_version;
        if !self.socket.supports_deferred_sync_writes()
            || self.deferred_sync.0.len() >= MAX_DEFERRED_SYNC_WRITES
        {
            return self.drain_effects(lane, payload_id, &targets);
        }
        let batch = self.client.drain_work(lane, payload_id, true, 128)?;
        ensure!(
            batch.status == NETWORK_EFFECT_BATCH_STATUS_OK,
            "Sync drain failed: {}",
            batch.error_code
        );
        let retained = (!batch.more_available)
            .then(|| {
                response_bytes(
                    &batch.effects,
                    &source.peer,
                    self.deferred_sync.available_bytes(),
                )
            })
            .flatten();
        if let Some(charged_bytes) = retained {
            let stage = self.start_packet_stage(
                "native_handler",
                "native_effects",
                self.packet_observation.handler,
            );
            let result = self.advance_sync_response(Response {
                peer: source.peer.clone(),
                effects: batch.effects.into(),
                charged_bytes,
                write: None,
            });
            self.end_packet_stage(
                stage,
                if result.is_ok() {
                    "sync_response_dispatched"
                } else {
                    "effect_drain_failed"
                },
            );
            return result;
        }
        self.drain_effects_with_batch(lane, payload_id, &targets, Some(batch), false)
            .map(|_| ())
    }

    fn advance_sync_response(&mut self, mut response: Response) -> Result<()> {
        while let Some(mut effect) = response.effects.pop_front() {
            if effect.kind != NETWORK_EFFECT_KIND_SEND_PACKET {
                let targets = self.source_targets(&response.peer);
                if let Err(error) = self.execute_effect_batch(vec![effect], &targets) {
                    return self.fail_remaining_sync_effects(response, error);
                }
                continue;
            }
            let kind = response_packet(&effect).expect("Deferred packet kind checked at admission");
            #[cfg(feature = "packet_pipeline_bench")]
            let trace = self
                .slow_peer_trace
                .as_ref()
                .and_then(|trace| trace.start(&effect));
            let payload = std::mem::take(&mut effect.payload_bytes);
            match self.socket.defer_sync_write(&response.peer, kind, payload) {
                Ok(()) => {
                    response.write = Some(PendingWrite {
                        effect,
                        #[cfg(feature = "packet_pipeline_bench")]
                        trace,
                    });
                    self.deferred_sync.0.insert(response.peer.node, response);
                    return Ok(());
                }
                Err(error) => {
                    let result = to_effect_result(effect, Err(error));
                    if let Err(error) = self.acknowledge_effect_results(vec![result]) {
                        return self.fail_remaining_sync_effects(response, error);
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) fn finish_deferred_sync(&mut self, stopping: bool) {
        let mut peers = [const { None }; MAX_DEFERRED_SYNC_WRITES];
        for (slot, response) in peers.iter_mut().zip(self.deferred_sync.0.values()) {
            *slot = Some(response.peer.clone());
        }
        for peer in peers.into_iter().flatten() {
            if let Err(error) = self.complete_sync_write(&peer, stopping, stopping) {
                tracing::warn!(target: "rustaxa::network", event = "sync_response_effect_failed",
                    error = %format_args!("{error:#}"), "Cannot finish sync response");
            }
        }
        #[cfg(feature = "packet_pipeline_bench")]
        if stopping && let Some(trace) = &self.slow_peer_trace {
            trace.record_shutdown(slow_peer_benchmark::DeferredUsage {
                responses: (
                    self.deferred_sync.0.len(),
                    MAX_RESPONSE_BYTES - self.deferred_sync.available_bytes(),
                ),
                socket_writes: self.socket.deferred_sync_usage(),
                relays: (self.deferred_relays.count, self.deferred_relays.bytes),
            });
        }
    }

    pub(super) fn finish_sync_to_peer(&mut self, peer: &PeerRef) -> Result<()> {
        while self.deferred_sync.contains(peer) {
            self.complete_sync_write(peer, true, false)?;
        }
        Ok(())
    }

    fn complete_sync_write(&mut self, peer: &PeerRef, wait: bool, stopping: bool) -> Result<()> {
        let (result, _times) = match self.socket.take_deferred_sync_write(peer, wait) {
            Ok(None) => return Ok(()),
            Ok(Some(completion)) => (
                completion.result,
                Some((completion.started, completion.completed)),
            ),
            Err(error) => (Err(error), None),
        };
        let mut response = self
            .deferred_sync
            .0
            .remove(&peer.node)
            .expect("Deferred sync response");
        let write = response.write.take().expect("Pending sync write");
        #[cfg(feature = "packet_pipeline_bench")]
        let succeeded = result.is_ok();
        let ack = self.acknowledge_effect_results(vec![to_effect_result(write.effect, result)]);
        if let Err(error) = ack {
            let result = self.fail_remaining_sync_effects(response, error);
            self.finish_relay_to_peer(peer, stopping)?;
            return result;
        }
        #[cfg(feature = "packet_pipeline_bench")]
        if let (Some(trace), Some(write), Some((started, completed))) =
            (&self.slow_peer_trace, write.trace, _times)
        {
            trace.acknowledge(vec![write.complete_at(started, completed, succeeded)]);
        }
        let remainder = if stopping {
            self.retire_sync_effects(response, "Network host stopped")
        } else {
            self.advance_sync_response(response)
        };
        if !self.deferred_sync.contains(peer) {
            self.finish_relay_to_peer(peer, stopping)?;
        }
        remainder
    }

    fn fail_remaining_sync_effects(&self, response: Response, error: anyhow::Error) -> Result<()> {
        self.retire_sync_effects(response, "Sync response acknowledgment failed")?;
        Err(error)
    }

    fn retire_sync_effects(&self, response: Response, reason: &'static str) -> Result<()> {
        if !response.effects.is_empty() {
            let results = response
                .effects
                .into_iter()
                .map(|effect| to_effect_result(effect, Err(anyhow::anyhow!(reason))))
                .collect();
            self.acknowledge_effect_results(results)?;
        }
        Ok(())
    }
}

fn response_packet(effect: &NetworkEffect) -> Option<PacketType> {
    let packet = PacketType::try_from(u8::try_from(effect.packet_kind).ok()?).ok()?;
    matches!(
        packet,
        PacketType::PbftSyncPacket | PacketType::PbftBlocksBundlePacket
    )
    .then_some(packet)
}

fn response_bytes(effects: &[NetworkEffect], peer: &PeerRef, available: usize) -> Option<usize> {
    if !effects.iter().any(|effect| {
        effect.kind == NETWORK_EFFECT_KIND_SEND_PACKET
            && effect.payload_bytes.len() >= MIN_DEFERRED_PACKET_SIZE
    }) {
        return None;
    }
    effects.iter().try_fold(0usize, |bytes, effect| {
        let fits = effect.dependency_id == 0
            && effect.peer_id == peer.node.0.0
            && match effect.kind {
                NETWORK_EFFECT_KIND_SEND_PACKET => {
                    response_packet(effect).is_some() && effect.payload_bytes.len() < PACKET_LIMIT
                }
                NETWORK_EFFECT_KIND_CLEAR_PEER_SYNCING => true,
                _ => false,
            };
        let bytes = bytes.checked_add(effect.payload_bytes.capacity())?;
        (fits && bytes <= available).then_some(bytes)
    })
}

const MAX_RETAINED_RELAYS: usize = 512;
const MAX_RETAINED_RELAYS_PER_PEER: usize = 128;
const MAX_RETAINED_RELAY_BYTES: usize = 16 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Relays {
    peers: BTreeMap<NodeId, PeerRelays>,
    sources: BTreeMap<(u32, u64), RelaySource>,
    count: usize,
    bytes: usize,
}

struct PeerRelays {
    peer: PeerRef,
    sends: VecDeque<NetworkEffect>,
}

struct RelaySource {
    targets: BTreeMap<NodeId, PeerRef>,
    remaining: usize,
    planning: bool,
}

impl Relays {
    fn enqueue(&mut self, peer: &PeerRef, effect: NetworkEffect) -> Option<NetworkEffect> {
        let bytes = effect.payload_bytes.capacity();
        if self.count >= MAX_RETAINED_RELAYS
            || bytes > MAX_RETAINED_RELAY_BYTES - self.bytes
            || self.peers.get(&peer.node).is_some_and(|queued| {
                queued.peer != *peer || queued.sends.len() >= MAX_RETAINED_RELAYS_PER_PEER
            })
        {
            return Some(effect);
        }

        let source = self
            .sources
            .entry((effect.transport_lane, effect.source_payload_id))
            .or_insert_with(|| RelaySource {
                targets: Default::default(),
                remaining: 0,
                planning: true,
            });
        source
            .targets
            .entry(peer.node)
            .or_insert_with(|| peer.clone());
        source.remaining += 1;
        self.peers
            .entry(peer.node)
            .or_insert_with(|| PeerRelays {
                peer: peer.clone(),
                sends: VecDeque::new(),
            })
            .sends
            .push_back(effect);
        self.count += 1;
        self.bytes += bytes;
        None
    }

    pub(super) fn waiting(&self, lane: u32, source: u64) -> bool {
        self.sources
            .get(&(lane, source))
            .is_some_and(|source| source.remaining != 0)
    }

    pub(super) fn finish_plan(&mut self, lane: u32, source: u64) {
        let key = (lane, source);
        if let Some(source) = self.sources.get_mut(&key) {
            if source.remaining == 0 {
                self.sources.remove(&key);
            } else {
                source.planning = false;
            }
        }
    }

    fn retire(&mut self, key: (u32, u64), bytes: usize) -> Option<BTreeMap<NodeId, PeerRef>> {
        self.count -= 1;
        self.bytes -= bytes;
        let source = self.sources.get_mut(&key).expect("Queued relay source");
        source.remaining -= 1;
        if !source.planning && source.remaining == 0 {
            self.sources.remove(&key).map(|source| source.targets)
        } else {
            None
        }
    }
}

impl Worker {
    pub(super) fn retain_busy_relays(
        &mut self,
        effects: Vec<NetworkEffect>,
        targets: &BTreeMap<NodeId, PeerRef>,
    ) -> (Vec<NetworkEffect>, Vec<NetworkEffect>) {
        let mut ready = Vec::new();
        let mut overflow = Vec::new();
        let mut full = Vec::new();
        for effect in effects {
            let node = NodeId::new(effect.peer_id);
            if effect.kind != NETWORK_EFFECT_KIND_SEND_PACKET {
                ready.push(effect);
                continue;
            }
            let Some(peer) = targets
                .get(&node)
                .filter(|peer| self.deferred_sync.contains(peer))
            else {
                ready.push(effect);
                continue;
            };
            if full.contains(&node) {
                overflow.push(effect);
            } else if let Some(effect) = self.deferred_relays.enqueue(peer, effect) {
                full.push(node);
                overflow.push(effect);
            }
        }
        (ready, overflow)
    }

    fn finish_relay_to_peer(&mut self, peer: &PeerRef, stopping: bool) -> Result<()> {
        if !self
            .deferred_relays
            .peers
            .get(&peer.node)
            .is_some_and(|queued| queued.peer == *peer)
        {
            return Ok(());
        }
        let Some(queued) = self.deferred_relays.peers.remove(&peer.node) else {
            return Ok(());
        };
        let mut first_error = None;
        let targets = self.source_targets(&queued.peer);
        for effect in queued.sends {
            let key = (effect.transport_lane, effect.source_payload_id);
            let bytes = effect.payload_bytes.capacity();
            let result = if stopping {
                self.acknowledge_effect_results(vec![to_effect_result(
                    effect,
                    Err(anyhow::anyhow!("Network host stopped")),
                )])
            } else {
                self.execute_effect_batch(vec![effect], &targets)
            };
            if let Err(error) = result {
                first_error.get_or_insert(error);
            }
            if let Some(targets) = self.deferred_relays.retire(key, bytes)
                && let Err(error) = self.drain_relay_followups(key.0, key.1, &targets)
            {
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    fn drain_relay_followups(
        &mut self,
        lane: u32,
        source: u64,
        targets: &BTreeMap<NodeId, PeerRef>,
    ) -> Result<()> {
        loop {
            let batch = self.client.drain_relay_followups(lane, source, 128)?;
            ensure!(
                batch.status == NETWORK_EFFECT_BATCH_STATUS_OK,
                "Relay follow-up drain failed: {}",
                batch.error_code
            );
            if batch.effects.is_empty() {
                ensure!(
                    !batch.more_available,
                    "Unresolved relay dependencies for {source}"
                );
                return Ok(());
            }
            self.execute_effect_batch(batch.effects, targets)?;
        }
    }
}
