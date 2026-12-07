//! Completes native sync responses one ordered socket write at a time.

use rustaxa_consensus::network::service::*;
use rustaxa_network::transport::PACKET_LIMIT;

use super::{effects::to_effect_result, *};

const MAX_RESPONSES: usize = 4;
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
            || self.deferred_sync.0.len() >= MAX_RESPONSES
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
        self.drain_effects_with_batch(lane, payload_id, &targets, Some(batch))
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
        let mut peers = [const { None }; MAX_RESPONSES];
        for (slot, response) in peers.iter_mut().zip(self.deferred_sync.0.values()) {
            *slot = Some(response.peer.clone());
        }
        for peer in peers.into_iter().flatten() {
            if let Err(error) = self.complete_sync_write(&peer, stopping, stopping) {
                tracing::warn!(target: "rustaxa::network", event = "sync_response_effect_failed",
                    error = %format_args!("{error:#}"), "Cannot finish sync response");
            }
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
            return self.fail_remaining_sync_effects(response, error);
        }
        #[cfg(feature = "packet_pipeline_bench")]
        if let (Some(trace), Some(write), Some((started, completed))) =
            (&self.slow_peer_trace, write.trace, _times)
        {
            trace.acknowledge(vec![write.complete_at(started, completed, succeeded)]);
        }
        if stopping {
            self.retire_sync_effects(response, "Network host stopped")
        } else {
            self.advance_sync_response(response)
        }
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
