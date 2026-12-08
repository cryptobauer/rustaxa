//! Runs the socket scheduler and reports peer and sync transitions.

use super::diagnostics::{OperationLog, QueuePressureLog};
use super::*;
use std::sync::mpsc::Receiver;

#[cfg(test)]
mod tests;

#[derive(Default)]
struct StatusLog {
    local: OperationLog,
    pbft_sync: OperationLog,
}

impl StatusLog {
    fn observe(
        &mut self,
        local: &Result<ConsensusLiveStatus>,
        sync: &Result<NetworkPbftSyncSnapshot>,
        now: Instant,
    ) -> bool {
        self.local
            .observe("query_consensus_live_status", local, now);
        self.pbft_sync.observe("query_pbft_sync_status", sync, now);
        local
            .as_ref()
            .is_ok_and(|status| status.sync_queue_size == 0)
    }
}

impl Worker {
    pub(super) fn run(
        state: &Mutex<Option<Self>>,
        stop: &AtomicBool,
        ready: &AtomicUsize,
        interval: Duration,
        runtime: &RuntimeStatus,
        malicious_reports: Receiver<(PeerRef, u64)>,
    ) -> Result<()> {
        #[cfg(feature = "packet_pipeline_bench")]
        if let Some(cpu) = runtime.benchmark.as_ref().and_then(|control| control.cpu) {
            benchmark::pin_current_thread(cpu)?;
        }
        state
            .lock()
            .map_err(|_| anyhow::anyhow!("network scheduler lock poisoned"))?
            .as_ref()
            .context("network scheduler stopped")?
            .socket
            .register_packet_scheduler()?;
        let mut next_ping = Instant::now() + PING_INTERVAL;
        let mut next_status = Instant::now() + STATUS_INTERVAL;
        let mut next_gossip = Instant::now() + interval;
        let mut event_log = OperationLog::default();
        let mut discovery_log = OperationLog::default();
        let mut status_log = OperationLog::default();
        let mut sync_tick_log = OperationLog::default();
        let mut sync_retry_log = OperationLog::default();
        let mut gossip_log = OperationLog::default();
        let mut query_log = StatusLog::default();
        let mut pressure_log = QueuePressureLog::default();
        let metrics_enabled = runtime.sync_metrics.is_some();
        let mut highest_target_peer = None;
        let mut dashboard_peers = (0, None);
        let dashboard_enabled = runtime.dashboard_peers.is_some();
        let mut dashboard_dirty = dashboard_enabled;
        #[cfg(feature = "packet_pipeline_bench")]
        let mut benchmark = benchmark::SchedulerSample::default();
        while !stop.load(Ordering::Acquire) {
            let mut guard = state
                .lock()
                .map_err(|_| anyhow::anyhow!("network scheduler lock poisoned"))?;
            let worker = guard.as_mut().context("network scheduler stopped")?;
            worker.finish_deferred_sync(false);
            for source in malicious_reports.try_iter().take(32) {
                if worker.sync_peer().as_ref() == Some(&source) {
                    worker.malicious_disconnect(&source.0);
                }
            }
            let local = worker.query.consensus_live_status();
            let sync = worker.query.pbft_sync_status(worker.now_ms());
            let allow_proposals = query_log.observe(&local, &sync, Instant::now());
            if let Ok(sync) = &sync {
                worker.socket.set_deep_sync(sync.deep_syncing);
            }
            let catch_up_target_period = worker.observe_sync(
                local.ok().map(|status| status.finalized_chain_size),
                sync.as_ref().ok(),
                Instant::now(),
            );
            let observation_capacity = worker.can_observe();
            let pending_responses = &worker.deferred_sync;
            let event = worker.socket.try_poll_sources(allow_proposals, |source| {
                (source.packet_type != PacketType::GetPbftSyncPacket
                    || !pending_responses.contains(&source.peer))
                    && (observation_capacity
                        || !matches!(
                            source.packet_type,
                            PacketType::TransactionPacket
                                | PacketType::DagBlockPacket
                                | PacketType::DagSyncPacket
                        ))
            })?;
            let idle = event.is_none();
            if let Some(event) = event {
                #[cfg(feature = "packet_pipeline_bench")]
                let is_packet = matches!(&event, HostEvent::Packet(_));
                let result = match event {
                    HostEvent::Open(peer, info) => {
                        tracing::debug!(target: "rustaxa::network", event = "peer_connected",
                            peer = %format_args!("{:#x}", peer.node.0), session = peer.session.0,
                            address = %info.remote_addr,
                            protocol_version = u32::from(info.version), "Authenticated peer connected");
                        worker.open(peer, info)
                    }
                    HostEvent::Packet(packet) => {
                        #[cfg(feature = "packet_pipeline_bench")]
                        if let Some(control) = &runtime.benchmark {
                            benchmark.dispatch(control, worker, packet)
                        } else {
                            worker.dispatch(packet)
                        }
                        #[cfg(not(feature = "packet_pipeline_bench"))]
                        worker.dispatch(packet)
                    }
                    HostEvent::Close { peer, malicious } => {
                        if malicious {
                            worker.mark_malicious(&peer);
                        }
                        if worker
                            .peers
                            .get(&peer.node)
                            .is_some_and(|state| state.session == peer)
                        {
                            if let Some(state) = worker.peers.remove(&peer.node) {
                                state.dag.observe_disconnected();
                            }
                            worker.update_dag_repair_age();
                        }
                        worker.close_sync(&peer)
                    }
                };
                #[cfg(feature = "packet_pipeline_bench")]
                if is_packet && let Some(control) = &runtime.benchmark {
                    benchmark.complete(control, result.is_err());
                }
                event_log.observe("handle_event", &result, Instant::now());
                let mut lane_counts = [0; 2];
                let mut highest_target = None;
                for peer in worker
                    .peers
                    .values()
                    .filter(|peer| peer.ready && worker.socket.is_live(&peer.session))
                {
                    lane_counts[usize::from(peer.lane == 6)] += 1;
                    if (metrics_enabled || dashboard_enabled)
                        && let Some(period) = peer.advertised_period
                        && highest_target.is_none_or(|(_, best)| period > best)
                    {
                        highest_target = Some((&peer.session, period));
                    }
                }
                highest_target_peer = highest_target.map(|(peer, period)| (peer.clone(), period));
                worker.socket.set_ready_counts(lane_counts);
                let count = lane_counts[0] + lane_counts[1];
                ready.store(count, Ordering::Release);
                if dashboard_enabled {
                    let sample = (
                        count,
                        highest_target_peer.as_ref().map(|(_, period)| *period),
                    );
                    dashboard_dirty |= sample != dashboard_peers;
                    dashboard_peers = sample;
                }
            }
            if dashboard_dirty
                && let Some(cache) = &runtime.dashboard_peers
                && let Ok(mut published) = cache.try_lock()
            {
                *published = Some(dashboard_peers);
                dashboard_dirty = false;
            }
            let now = Instant::now();
            let active = ready.load(Ordering::Acquire);
            worker.peer_log.observe(active, now, || {
                (!stop.load(Ordering::Acquire))
                    .then(|| worker.socket.connection_metrics().snapshot())
            });
            let Worker {
                discovery,
                socket,
                peer_log,
                ..
            } = worker;
            if let Some(discovery) = discovery {
                discovery_log.observe(
                    "poll_discovery",
                    &discovery.poll(socket, peer_log, active, now),
                    now,
                );
            }
            if now >= next_ping {
                next_ping = now + PING_INTERVAL;
                worker.socket.ping_all();
            }
            if now >= next_status {
                next_status = now + STATUS_INTERVAL;
                let blacklist_timeout = worker.blacklist_timeout;
                if !blacklist_timeout.is_zero() {
                    worker.blacklist.retain(|_, since| {
                        now.duration_since(*since).as_secs() <= blacklist_timeout.as_secs()
                    });
                }
                status_log.observe("broadcast_status", &worker.broadcast_status(), now);
                sync_tick_log.observe("tick_pbft_sync", &worker.tick_sync(), now);
            }
            sync_retry_log.observe("retry_pbft_sync", &worker.retry_sync(now), now);
            if now >= next_gossip {
                next_gossip = now + interval;
                #[cfg(feature = "packet_pipeline_bench")]
                if runtime.benchmark.is_some() {
                    let result = benchmark.gossip(worker);
                    gossip_log.observe("gossip_transactions", &result, now);
                } else {
                    gossip_log.observe("gossip_transactions", &worker.gossip_transactions(), now);
                }
                #[cfg(not(feature = "packet_pipeline_bench"))]
                gossip_log.observe("gossip_transactions", &worker.gossip_transactions(), now);
            }
            let depth = worker.socket.queued_packets();
            #[cfg(feature = "packet_pipeline_bench")]
            if let Some(control) = &runtime.benchmark {
                benchmark.checkpoint(control, worker, depth);
            }
            let limit = runtime.packet_queue_limit;
            let queue_sample_at = Instant::now();
            runtime.packet_queue_depth.store(depth, Ordering::Release);
            let peer = worker.sync_peer();
            let status = SyncStatus {
                advertised_target_period: if metrics_enabled {
                    let source = sync.as_ref().ok().and_then(|sync| {
                        peer.as_ref().filter(|(peer, generation)| {
                            sync.active
                                && sync.has_peer
                                && sync.generation == *generation
                                && sync.peer_id == peer.node.0.0
                        })
                    });
                    source
                        .and_then(|(peer, _)| worker.advertised_period(peer))
                        .or_else(|| {
                            highest_target_peer
                                .as_ref()
                                .filter(|(peer, _)| worker.socket.is_live(peer))
                                .map(|(_, period)| *period)
                        })
                } else {
                    None
                },
                peer,
                catch_up_target_period,
                available: metrics_enabled && sync.is_ok(),
                active: metrics_enabled && sync.is_ok_and(|status| status.active),
            };
            let mut published = runtime.sync.write().expect("sync snapshot lock");
            if *published != status {
                *published = status;
            }
            drop(published);
            drop(guard);
            pressure_log.observe(depth, limit, queue_sample_at);
            if idle {
                thread::park_timeout(Duration::from_millis(2));
            }
        }
        Ok(())
    }

    fn advertised_period(&self, peer: &PeerRef) -> Option<u64> {
        self.peers
            .get(&peer.node)
            .filter(|state| state.session == *peer && state.ready && self.socket.is_live(peer))
            .and_then(|state| state.advertised_period)
    }
}
