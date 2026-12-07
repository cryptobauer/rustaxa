//! Transfers one exact session's writer for each deferred sync packet.

use std::{net::Shutdown, sync::mpsc::TryRecvError, time::Instant};

use crate::transport::PACKET_LIMIT;

use super::*;

/// Limits active sync write jobs per socket host.
pub const MAX_DEFERRED_SYNC_WRITES: usize = 5;
const MAX_DEFERRED_BYTES: usize = 128 * 1024 * 1024;

pub(super) struct DeferredWrite {
    bytes: usize,
    result: Receiver<WriteResult>,
    worker: WriterWorker,
}

type WriteResult = (SessionWriter, DeferredWriteCompletion);

struct WriteJob {
    writer: SessionWriter,
    kind: PacketType,
    payload: Vec<u8>,
    collector: Option<Arc<PacketCollector>>,
    lane: u32,
    result: SyncSender<WriteResult>,
}

impl WriteJob {
    fn run(self) {
        let Self {
            mut writer,
            kind,
            payload,
            collector,
            lane,
            result,
        } = self;
        let started = Instant::now();
        let (outcome, write_result) = writer.send_packet_with_status(kind, &payload);
        let completed = Instant::now();
        if outcome == PacketWriteOutcome::Written
            && let Some(collector) = collector
        {
            collector.outbound(lane, kind);
        }
        drop(payload);
        let _ = result.try_send((
            writer,
            DeferredWriteCompletion {
                started,
                completed,
                result: write_result.map(|_| ()),
                outcome,
            },
        ));
    }
}

pub(super) struct WriterWorker {
    mailbox: Option<SyncSender<WriteJob>>,
    thread: Option<JoinHandle<()>>,
}

impl WriterWorker {
    fn start() -> Result<Self> {
        let (mailbox, jobs) = sync_channel::<WriteJob>(1);
        let thread = thread::Builder::new()
            .name("rlpx-sync-writer".into())
            .spawn(move || {
                while let Ok(job) = jobs.recv() {
                    job.run();
                }
            })
            .context("Start sync writer")?;
        Ok(Self {
            mailbox: Some(mailbox),
            thread: Some(thread),
        })
    }

    fn submit(&self, job: WriteJob) -> Result<()> {
        self.mailbox
            .as_ref()
            .expect("Sync writer mailbox")
            .try_send(job)
            .map_err(|_| anyhow::anyhow!("Sync writer could not accept the write"))
    }
}

impl Drop for WriterWorker {
    fn drop(&mut self) {
        drop(self.mailbox.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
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
        let writer = socket.writer.take().context("Sync writer already busy")?;
        let (send, result) = sync_channel(1);
        // Each worker belongs to an active write or the idle pool. An empty pool
        // means the active job count accounts for every worker.
        let job = self
            .idle_sync_writers
            .pop()
            .map_or_else(WriterWorker::start, Ok)
            .and_then(|worker| {
                worker.submit(WriteJob {
                    writer,
                    kind,
                    payload,
                    collector: self.packet_collector.clone(),
                    lane: active.lane,
                    result: send,
                })?;
                Ok(DeferredWrite {
                    bytes: charge,
                    result,
                    worker,
                })
            });
        socket.deferred = Some(job.inspect_err(|_| {
            active.alive.store(false, Ordering::Release);
        })?);
        Ok(())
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
        let result = if wait {
            job.result.recv().map_err(|_| TryRecvError::Disconnected)
        } else {
            job.result.try_recv()
        };
        if matches!(result, Err(TryRecvError::Empty)) {
            return Ok(None);
        }
        let job = socket.deferred.take().expect("Deferred sync write");
        match result {
            Ok((writer, completion)) => {
                if completion.outcome == PacketWriteOutcome::Failed {
                    active.alive.store(false, Ordering::Release);
                }
                socket.writer = Some(writer);
                self.idle_sync_writers.push(job.worker);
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
    ensure!(
        jobs < MAX_DEFERRED_SYNC_WRITES,
        "Sync writer job limit reached"
    );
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
    use crate::transport::{Message, SessionConfig, node_id};

    use super::*;

    #[test]
    fn refuses_jobs_and_payloads_above_limits() {
        assert!(check_capacity(MAX_DEFERRED_SYNC_WRITES, 0, 1, 1).is_err());
        assert!(check_capacity(0, 0, PACKET_LIMIT, PACKET_LIMIT).is_err());
        assert!(check_capacity(1, MAX_DEFERRED_BYTES - 1, 1, 2).is_err());
        assert!(check_capacity(1, MAX_DEFERRED_BYTES - 1, 1, 1).is_ok());
    }

    #[test]
    fn reuses_worker_after_the_physical_result_is_taken() {
        let mut host = SocketHost::bind(HostConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            secret: [1; 32],
            max_peers: 1,
        })
        .unwrap();
        let address = host.address();
        let dial = thread::spawn(move || {
            let socket = TcpStream::connect(address).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let local = node_id(&SecretKey::from_byte_array(&[1; 32]).unwrap());
            let remote = SecretKey::from_byte_array(&[2; 32]).unwrap();
            Session::connect(socket, remote, local, &SessionConfig::default()).unwrap()
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        let peer = loop {
            assert!(Instant::now() < deadline, "socket handshake timed out");
            if let Some(HostEvent::Open(peer, _)) = host.poll().unwrap() {
                break peer;
            }
        };
        let (_, mut reader, _writer) = dial.join().unwrap().into_parts();
        let kind = PacketType::PbftSyncPacket;

        host.defer_sync_write(&peer, kind, vec![0xc0]).unwrap();
        assert_eq!(host.deferred_sync_usage(), (1, 1));
        assert!(host.idle_sync_writers.is_empty());
        assert!(host.defer_sync_write(&peer, kind, vec![0xc0]).is_err());
        assert_eq!(
            host.take_deferred_sync_write(&peer, true)
                .unwrap()
                .unwrap()
                .outcome,
            PacketWriteOutcome::Written
        );
        assert!(matches!(
            reader.receive().unwrap().0,
            Message::Packet { packet_type, payload } if packet_type == kind && payload.as_ref() == [0xc0]
        ));
        assert_eq!(host.deferred_sync_usage(), (0, 0));
        let thread_id = |host: &SocketHost| {
            assert_eq!(host.idle_sync_writers.len(), 1);
            host.idle_sync_writers[0]
                .thread
                .as_ref()
                .unwrap()
                .thread()
                .id()
        };
        let first = thread_id(&host);

        host.defer_sync_write(&peer, kind, vec![0xff]).unwrap();
        let rejected = host.take_deferred_sync_write(&peer, true).unwrap().unwrap();
        assert!(rejected.result.is_err());
        assert_eq!(rejected.outcome, PacketWriteOutcome::Rejected);
        assert!(host.is_live(&peer));
        assert_eq!(thread_id(&host), first);
        assert_eq!(host.deferred_sync_usage(), (0, 0));
        drop(host);
        assert!(reader.receive().is_err());
    }
}
