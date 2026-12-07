//! Transfers one exact session's writer for each deferred sync packet.

use std::{net::Shutdown, time::Instant};

use crate::transport::PACKET_LIMIT;

use super::*;

const MAX_DEFERRED_WRITES: usize = 4;
const MAX_DEFERRED_BYTES: usize = 128 * 1024 * 1024;

pub(super) struct DeferredWrite {
    bytes: usize,
    worker: JoinHandle<(SessionWriter, DeferredWriteCompletion)>,
}

impl DeferredWrite {
    pub(super) fn join(self) {
        let _ = self.worker.join();
    }
}

/// Physical result of one accepted deferred write.
pub struct DeferredWriteCompletion {
    /// Time just before the session writer started.
    pub started: Instant,
    /// Time when the session writer returned.
    pub completed: Instant,
    /// Outcome from the local writer.
    pub result: Result<()>,
    outcome: PacketWriteOutcome,
}

impl SocketIo {
    pub(super) fn interrupt(&self) {
        let mut cancellation = self.cancellation.lock().expect("Connection shutdown lock");
        cancellation.stopped = true;
        if let Some(socket) = &cancellation.socket {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }
}

impl SocketHost {
    /// Reports whether this host uses sockets for a sync response.
    pub fn supports_deferred_sync_writes(&self) -> bool {
        matches!(&self.io, HostIo::Socket { .. })
    }

    /// Returns the active job count and charged bytes of deferred socket writes.
    pub fn deferred_sync_usage(&self) -> (usize, usize) {
        self.active
            .values()
            .filter_map(|active| match &active.io {
                ActiveIo::Socket(socket) => socket.deferred.as_ref(),
                #[cfg(feature = "packet_pipeline_bench")]
                ActiveIo::Benchmark(_) => None,
            })
            .fold((0, 0), |(jobs, bytes), job| (jobs + 1, bytes + job.bytes))
    }

    /// Starts one ordered write for a served PBFT sync response.
    ///
    /// A busy or expired exact session and a full writer budget return an error.
    /// Success means the worker accepted the write. Take its physical result
    /// before acknowledging the effect or starting the next write to that session.
    pub fn defer_sync_write(
        &mut self,
        peer: &PeerRef,
        kind: PacketType,
        payload: Vec<u8>,
    ) -> Result<()> {
        ensure!(
            matches!(
                kind,
                PacketType::PbftSyncPacket | PacketType::PbftBlocksBundlePacket
            ),
            "Unsupported deferred packet type {kind:?}"
        );
        ensure!(self.is_live(peer), "Sync write target session expired");
        let (jobs, bytes) = self.deferred_sync_usage();
        let charge = payload.capacity();
        check_capacity(jobs, bytes, payload.len(), charge)?;
        let active = self.active.get_mut(&peer.node).expect("Live sync session");
        #[cfg(not(feature = "packet_pipeline_bench"))]
        let ActiveIo::Socket(socket) = &mut active.io;
        #[cfg(feature = "packet_pipeline_bench")]
        let socket = match &mut active.io {
            ActiveIo::Socket(socket) => socket,
            ActiveIo::Benchmark(_) => anyhow::bail!("Deferred sync requires a socket"),
        };
        let mut writer = socket.writer.take().context("Sync writer already busy")?;
        let collector = self.packet_collector.clone();
        let lane = active.lane;
        let worker = thread::Builder::new()
            .name("rlpx-sync-writer".into())
            .spawn(move || {
                let started = Instant::now();
                let (outcome, result) = writer.send_packet_with_status(kind, &payload);
                let completed = Instant::now();
                if outcome == PacketWriteOutcome::Written
                    && let Some(collector) = collector
                {
                    collector.outbound(lane, kind);
                }
                (
                    writer,
                    DeferredWriteCompletion {
                        started,
                        completed,
                        result: result.map(|_| ()),
                        outcome,
                    },
                )
            });
        match worker {
            Ok(worker) => {
                socket.deferred = Some(DeferredWrite {
                    bytes: charge,
                    worker,
                });
                Ok(())
            }
            Err(error) => {
                active.alive.store(false, Ordering::Release);
                Err(error).context("Start sync writer")
            }
        }
    }

    /// Takes the completed write for the exact session.
    ///
    /// A finished worker's writer becomes available for the next packet.
    /// Set `wait` when a same-session caller requires the writer immediately
    /// or after shutdown has interrupted active writes.
    pub fn take_deferred_sync_write(
        &mut self,
        peer: &PeerRef,
        wait: bool,
    ) -> Result<Option<DeferredWriteCompletion>> {
        let active = self
            .active
            .get_mut(&peer.node)
            .filter(|active| active.peer == *peer)
            .context("Deferred sync session expired")?;
        #[cfg(not(feature = "packet_pipeline_bench"))]
        let ActiveIo::Socket(socket) = &mut active.io;
        #[cfg(feature = "packet_pipeline_bench")]
        let socket = match &mut active.io {
            ActiveIo::Socket(socket) => socket,
            ActiveIo::Benchmark(_) => anyhow::bail!("Deferred sync requires a socket"),
        };
        let job = socket
            .deferred
            .as_ref()
            .context("Missing deferred sync write")?;
        if !wait && !job.worker.is_finished() {
            return Ok(None);
        }
        let job = socket.deferred.take().expect("Deferred sync write");
        match job.worker.join() {
            Ok((writer, completion)) => {
                if completion.outcome == PacketWriteOutcome::Failed {
                    active.alive.store(false, Ordering::Release);
                }
                socket.writer = Some(writer);
                Ok(Some(completion))
            }
            Err(_) => {
                active.alive.store(false, Ordering::Release);
                anyhow::bail!("Deferred sync writer stopped unexpectedly")
            }
        }
    }
}

fn check_capacity(jobs: usize, bytes: usize, length: usize, charge: usize) -> Result<()> {
    ensure!(jobs < MAX_DEFERRED_WRITES, "Sync writer job limit reached");
    ensure!(
        length < PACKET_LIMIT,
        "Sync packet exceeds the transport limit"
    );
    ensure!(
        charge <= MAX_DEFERRED_BYTES.saturating_sub(bytes),
        "Sync writer byte limit reached"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_jobs_and_payloads_above_limits() {
        assert!(check_capacity(MAX_DEFERRED_WRITES, 0, 1, 1).is_err());
        assert!(check_capacity(0, 0, PACKET_LIMIT, PACKET_LIMIT).is_err());
        assert!(check_capacity(1, MAX_DEFERRED_BYTES - 1, 1, 2).is_err());
        assert!(check_capacity(1, MAX_DEFERRED_BYTES - 1, 1, 1).is_ok());
    }
}
