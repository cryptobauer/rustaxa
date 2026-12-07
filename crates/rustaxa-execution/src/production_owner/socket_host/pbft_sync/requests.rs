//! Sends PBFT sync requests and records their batch outcomes.

use super::*;

impl Worker {
    pub(in crate::production_owner::socket_host) fn send_sync_effect(
        &mut self,
        effect: &NetworkEffect,
        peer: &PeerRef,
    ) -> Result<()> {
        let outcome = self
            .begin_sync_session(effect.transport_lane, Some(peer))?
            .context("PBFT sync effect did not start a generation")?;
        self.begin_sync_batch(outcome.request_period);
        execute_sync_effect(
            self,
            effect,
            &outcome,
            |worker, payload| {
                worker.send_packet_observed(
                    effect.source_payload_id,
                    peer,
                    PacketType::GetPbftSyncPacket,
                    payload,
                )
            },
            Self::stop_failed_sync_request,
        )
    }

    pub(super) fn request_sync_period(
        &mut self,
        period: u64,
        source_id: Option<u64>,
    ) -> Result<()> {
        let peer = self
            .sync_session
            .as_ref()
            .context("PBFT sync session absent")?
            .peer
            .clone();
        self.begin_sync_batch(period);
        let send = (|| {
            let state = self
                .peers
                .get(&peer.node)
                .context("PBFT sync source left")?;
            ensure!(
                state.session == peer && period <= state.chain_size,
                "PBFT sync period unavailable"
            );
            let payload = sync_request_payload(period);
            if let Some(source_id) = source_id {
                self.send_packet_observed(source_id, &peer, PacketType::GetPbftSyncPacket, &payload)
            } else {
                self.finish_sync_to_peer(&peer)?;
                self.socket
                    .send(&peer, PacketType::GetPbftSyncPacket, &payload)
            }
        })();
        if send.is_err() {
            self.stop_failed_sync_request(NETWORK_PBFT_SYNC_STOP_REASON_TRANSPORT_FAILED)?;
        }
        send
    }

    fn begin_sync_batch(&mut self, period: u64) {
        if let Some(session) = &mut self.sync_session {
            session.batch_started_at = self.sync_metrics.as_ref().map(|_| Instant::now());
            session.batch = SyncBatch::begin(&session.peer, session.generation, period);
        }
    }

    pub(super) fn finish_sync_batch(
        &mut self,
        outcome: SyncBatchOutcome,
        retry_reason: Option<&str>,
    ) {
        if let Some(started_at) = self
            .sync_session
            .as_mut()
            .and_then(|session| session.batch_started_at.take())
            && let Some(metrics) = self.sync_metrics.as_ref()
        {
            let elapsed = started_at.elapsed();
            metrics
                .lock()
                .expect("sync metrics lock")
                .record_batch(outcome, elapsed);
        }
        let log_outcome = match outcome {
            SyncBatchOutcome::IngressFailed => "failed",
            _ => outcome.as_str(),
        };
        self.finish_sync_batch_log(log_outcome, retry_reason);
    }

    pub(super) fn finish_sync_batch_log(&mut self, outcome: &str, retry_reason: Option<&str>) {
        if let Some(session) = &mut self.sync_session
            && let Some(batch) = session.batch.take()
        {
            batch.finish(&session.peer, session.generation, outcome, retry_reason);
        }
    }

    fn stop_failed_sync_request(&mut self, reason: u8) -> Result<()> {
        let result = self.stop_sync(reason);
        self.finish_sync_batch(SyncBatchOutcome::TransportFailed, Some("request_failed"));
        result
    }
}
