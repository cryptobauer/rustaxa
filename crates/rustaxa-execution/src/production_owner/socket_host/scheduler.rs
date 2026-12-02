//! Runs the socket scheduler and reports peer and sync transitions.

use super::diagnostics::{OperationLog, PeerLog};
use super::*;
use std::sync::mpsc::Receiver;

impl Worker {
    pub(super) fn run(
        state: &Mutex<Option<Self>>,
        stop: &AtomicBool,
        ready: &AtomicUsize,
        interval: Duration,
        runtime: &RuntimeStatus,
        malicious_reports: Receiver<(PeerRef, u64)>,
    ) -> Result<()> {
        let mut next_ping = Instant::now() + PING_INTERVAL;
        let mut next_status = Instant::now() + STATUS_INTERVAL;
        let mut next_gossip = Instant::now() + interval;
        let mut peer_log = PeerLog::default();
        let mut event_log = OperationLog::default();
        let mut discovery_log = OperationLog::default();
        let mut status_log = OperationLog::default();
        let mut sync_tick_log = OperationLog::default();
        let mut sync_retry_log = OperationLog::default();
        let mut gossip_log = OperationLog::default();
        while !stop.load(Ordering::Acquire) {
            let mut guard = state
                .lock()
                .map_err(|_| anyhow::anyhow!("network scheduler lock poisoned"))?;
            let worker = guard.as_mut().context("network scheduler stopped")?;
            for source in malicious_reports.try_iter().take(32) {
                if worker.sync_peer().as_ref() == Some(&source) {
                    worker.malicious_disconnect(&source.0);
                }
            }
            let local = worker.query.consensus_live_status();
            let allow_proposals = local
                .as_ref()
                .is_ok_and(|status| status.sync_queue_size == 0);
            let sync = worker.query.pbft_sync_status(worker.now_ms()).ok();
            if let Some(sync) = &sync {
                worker.socket.set_deep_sync(sync.deep_syncing);
            }
            let target_period = worker.observe_sync(
                local.ok().map(|status| status.finalized_chain_size),
                sync.as_ref(),
                Instant::now(),
            );
            let observation_capacity = worker.can_observe();
            let event = worker.socket.try_poll_filtered(allow_proposals, |kind| {
                observation_capacity
                    || !matches!(
                        kind,
                        PacketType::TransactionPacket
                            | PacketType::DagBlockPacket
                            | PacketType::DagSyncPacket
                    )
            })?;
            let idle = event.is_none();
            if let Some(event) = event {
                let result = match event {
                    HostEvent::Open(peer, info) => {
                        tracing::debug!(target: "rustaxa::network", event = "peer_connected",
                            peer = %format_args!("{:#x}", peer.node.0), session = peer.session.0,
                            address = %info.remote_addr,
                            protocol_version = u32::from(info.version), "Authenticated peer connected");
                        worker.open(peer, info)
                    }
                    HostEvent::Packet(packet) => worker.dispatch(packet),
                    HostEvent::Close { peer, malicious } => {
                        if malicious {
                            worker.mark_malicious(&peer);
                        }
                        if worker
                            .peers
                            .get(&peer.node)
                            .is_some_and(|state| state.session == peer)
                        {
                            worker.peers.remove(&peer.node);
                        }
                        worker.close_sync(&peer)
                    }
                };
                event_log.observe("handle_event", result, Instant::now());
                let mut lane_counts = [0; 2];
                for peer in worker
                    .peers
                    .values()
                    .filter(|peer| peer.ready && worker.socket.is_live(&peer.session))
                {
                    lane_counts[usize::from(peer.lane == 6)] += 1;
                }
                worker.socket.set_ready_counts(lane_counts);
                ready.store(lane_counts[0] + lane_counts[1], Ordering::Release);
            }
            let now = Instant::now();
            let active = ready.load(Ordering::Acquire);
            peer_log.observe(active, now);
            let Worker {
                discovery, socket, ..
            } = worker;
            if let Some(discovery) = discovery {
                discovery_log.observe("poll_discovery", discovery.poll(socket, active, now), now);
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
                status_log.observe("broadcast_status", worker.broadcast_status(), now);
                sync_tick_log.observe("tick_pbft_sync", worker.tick_sync(), now);
            }
            sync_retry_log.observe("retry_pbft_sync", worker.retry_sync(now), now);
            if now >= next_gossip {
                next_gossip = now + interval;
                gossip_log.observe("gossip_transactions", worker.gossip_transactions(), now);
            }
            runtime.queue_over_limit.store(
                worker.socket.queued_packets() > worker.queue_limit,
                Ordering::Release,
            );
            let sync = SyncStatus {
                peer: worker.sync_peer(),
                target_period,
            };
            let mut published = runtime.sync.write().expect("sync snapshot lock");
            if *published != sync {
                *published = sync;
            }
            drop(published);
            drop(guard);
            if idle {
                thread::sleep(Duration::from_millis(2));
            }
        }
        Ok(())
    }
}
