//! Applies PBFT sync packets for the active session.

use super::*;
use rustaxa_network::telemetry::PacketObjectReference;

impl Worker {
    pub(super) fn receive_sync(&mut self, source: &PacketSource, payload: &[u8]) -> Result<()> {
        let Some(session) = self
            .sync_session
            .as_ref()
            .filter(|session| session.peer == source.peer)
        else {
            self.observe_packet_outcome(PacketOutcome::DomainIgnored);
            return Ok(());
        };
        let span = session.batch.as_ref().map(SyncBatch::span);
        let _apply = span.as_ref().map(tracing::Span::enter);
        let result = self.apply_sync_packet(source, payload);
        if result.is_err() {
            self.finish_sync_batch(SyncBatchOutcome::IngressFailed, Some("ingress_failed"));
        }
        result
    }

    fn apply_sync_packet(&mut self, source: &PacketSource, payload: &[u8]) -> Result<()> {
        let session = self
            .sync_session
            .as_ref()
            .context("PBFT sync session absent")?;
        let admitted = self
            .client
            .apply_pbft_sync_command(self.sync_command(0, session)?)?;
        if !admitted.accepted || admitted.generation != session.generation {
            self.observe_packet_outcome(PacketOutcome::DomainIgnored);
            return Ok(());
        }
        let generation = session.generation;
        let peer_id = source.peer.node.0.0;
        let mut result = self.client.begin_pbft_sync_ingress(
            payload,
            source.packet_id,
            peer_id,
            generation,
            Vec::new(),
        )?;
        // An undecoded result keeps the packet ID and has a zero block hash.
        if result.source_payload_id == source.packet_id
            && !result.block_hash.is_zero()
            && let Some(capture) = self.packet_observation.capture_for(source)
        {
            capture.record_reference(PacketObjectReference::Pbft {
                period: result.period,
                hash: result.block_hash.0,
            });
        }
        while result.action == PbftSyncIngressAction::AwaitingSlashing {
            let effect = result
                .slashing_transaction_effect
                .as_ref()
                .context("missing slashing effect")?;
            let submitted = self.submit_slashing_transaction(effect);
            let continuation = self.client.report_pbft_sync_ingress_slashing(
                effect.proof_hash,
                submitted.as_ref().copied().unwrap_or(false),
                PbftSyncIngressSource {
                    payload_id: source.packet_id,
                    peer_id,
                    generation,
                },
            )?;
            submitted?;
            result = continuation;
        }
        self.observe_packet_outcome(match result.action {
            PbftSyncIngressAction::EnqueuedContinue => PacketOutcome::DomainAccepted,
            PbftSyncIngressAction::Duplicate => PacketOutcome::DomainDuplicate,
            PbftSyncIngressAction::SyncComplete => PacketOutcome::DomainSyncComplete,
            PbftSyncIngressAction::StopSyncing => PacketOutcome::DomainSyncStopped,
            PbftSyncIngressAction::Drop => PacketOutcome::DomainIgnored,
            PbftSyncIngressAction::Malicious | PbftSyncIngressAction::QueueRejected => {
                PacketOutcome::DomainRejected
            }
            PbftSyncIngressAction::AwaitingSlashing => PacketOutcome::DomainError,
        });
        if !self.socket.is_live(&source.peer) {
            return Ok(());
        }
        if let Some(batch) = self
            .sync_session
            .as_mut()
            .and_then(|session| session.batch.as_mut())
        {
            batch.record(result.period, result.action);
        }
        if result.action == PbftSyncIngressAction::EnqueuedContinue {
            self.sync_log.peer_resumed(result.period);
        }
        match result.action {
            PbftSyncIngressAction::Malicious => {
                self.finish_sync_batch(SyncBatchOutcome::Rejected, Some(&result.error_code));
                self.malicious_disconnect(&source.peer);
                return Ok(());
            }
            PbftSyncIngressAction::Drop => return Ok(()),
            _ => {}
        }
        let state = self
            .peers
            .get_mut(&source.peer.node)
            .context("PBFT sync peer left")?;
        state.dag_level = state.dag_level.max(result.max_dag_level);
        state.mark_known(
            NETWORK_OBJECT_KIND_PBFT_BLOCK,
            result.block_hash.0,
            self.transaction_cache_size,
        )?;
        state.chain_size = state.chain_size.max(result.period);
        if result.action == PbftSyncIngressAction::SyncComplete {
            return self.continue_sync(Retry::Complete, None, None, Some(source.packet_id));
        }
        if result.action == PbftSyncIngressAction::StopSyncing {
            return self.stop_sync(NETWORK_PBFT_SYNC_STOP_REASON_COMPLETED);
        }
        self.client
            .apply_pbft_sync_command(self.sync_command(1, self.sync_session.as_ref().unwrap())?)?;
        if result.current_cert_present {
            self.continue_sync(Retry::Complete, None, None, Some(source.packet_id))?;
        } else if result.last_block {
            self.continue_sync(
                Retry::Continue(0),
                Some(result.period),
                None,
                Some(source.packet_id),
            )?;
        }
        Ok(())
    }
}
