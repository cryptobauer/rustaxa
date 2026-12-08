//! Sends DAG sync packets and updates the matching peer session.

use super::*;

impl Worker {
    /// Sends the native sync effect and applies its session-local bookkeeping.
    pub(in crate::production_owner::socket_host) fn send_dag_sync_effect(
        &mut self,
        peer: &PeerRef,
        kind: PacketType,
        effect: &NetworkEffect,
    ) -> Result<()> {
        ensure!(
            effect.object_kind == NETWORK_OBJECT_KIND_DAG_SYNC_EGRESS_REQUEST,
            "unexpected DAG sync object kind"
        );
        if !self.socket.is_live(peer) {
            self.packet_observation
                .expired_send(effect.source_payload_id, peer, kind);
            anyhow::bail!("DAG sync target session expired");
        }
        let state = self
            .peers
            .get_mut(&peer.node)
            .filter(|state| state.session == *peer && state.ready)
            .context("DAG sync target session expired")?;
        match kind {
            PacketType::GetDagSyncPacket => {
                ensure!(
                    state.dag.pending_period.is_none(),
                    "DAG sync already pending"
                );
                state.dag.pending_period = Some(effect.period);
                let result = self.packet_observation.send(
                    &mut self.socket,
                    effect.source_payload_id,
                    peer,
                    kind,
                    &effect.payload_bytes,
                );
                if result.is_err() {
                    state.dag.complete_request(effect.period);
                } else if state.dag.repair_needed {
                    DAG_REPAIR.increment(0);
                    record(|| {
                        let event = Event::new("dag", "repair_request_sent")
                            .number("period", effect.period);
                        match state.dag.synced_at {
                            Some(stamp) if stamp.period != effect.period => {
                                event.number("previous_period", stamp.period)
                            }
                            _ => event,
                        }
                    });
                }
                result
            }
            PacketType::DagSyncPacket => {
                if effect.sync_start == effect.period {
                    state.syncing = false;
                    state.dag.served_at = Some(DagSyncStamp::now(effect.period));
                }
                self.send_packet_observed(
                    effect.source_payload_id,
                    peer,
                    kind,
                    &effect.payload_bytes,
                )
            }
            _ => anyhow::bail!("unexpected DAG sync effect packet type"),
        }
    }
}
