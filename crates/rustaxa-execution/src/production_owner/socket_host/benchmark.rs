//! Connects decoded packet producers and a memory sink to the native scheduler.

use std::sync::{
    atomic::AtomicU64,
    mpsc::{Receiver, Sender, channel},
};

use bytes::Bytes;
use rustaxa_consensus::consensus_application::benchmark_gate;

pub use super::benchmark_sink::{BenchmarkSink, SinkCounts, SinkPacket, SinkSnapshot};
use super::*;
pub use rustaxa_network::host::{BenchmarkAdmission, BenchmarkIngress};

mod dag_cost;
pub use dag_cost::DagCostReport;
pub(super) use dag_cost::DagCostTrace;

mod outcomes;
pub use outcomes::{TerminalOutcomes, TransactionMemberOutcomes};

const TIMEOUT: Duration = Duration::from_secs(30);

/// Number of packet IDs covered by the dispatch cost table.
pub const PACKET_KINDS: usize = PacketType::PacketCount as usize;

/// Cumulative cost of dispatch and synchronous effects for one packet kind.
#[derive(Clone, Copy, Debug, Default)]
pub struct DispatchCost {
    /// Timed dispatch calls.
    pub count: u64,
    /// Time on the scheduler CPU.
    pub cpu_ns: u64,
    /// Elapsed dispatch time, including blocked time.
    pub wall_ns: u64,
    /// Elapsed time to acquire the application mutation gate.
    pub gate_ns: u64,
    /// Application mutation gate acquisitions, including reentry.
    pub gate_calls: u64,
}

/// A running native scheduler with memory transport and a private application.
pub struct Pipeline {
    host: ProductionNetworkHost,
    client: ProductionNetworkClient,
    sink: BenchmarkSink,
}

/// Cumulative measurements sampled by the scheduler after dispatch and effects.
#[derive(Clone, Copy, Debug)]
pub struct PipelineCheckpoint {
    /// Time at the completed checkpoint.
    pub at: Instant,
    /// Packets returned from dispatch, including error outcomes.
    pub dispatched: u64,
    /// Dispatch calls that returned an error.
    pub dispatch_errors: u64,
    /// Scheduler thread CPU time since thread start, when available.
    pub scheduler_cpu_ns: Option<u64>,
    /// Queued packets remaining at the checkpoint.
    pub queued: usize,
    /// Packet store bytes still charged at the checkpoint.
    pub outstanding_bytes: usize,
    /// Packet arena slots still reserved or occupied.
    pub outstanding_slots: usize,
    /// Periodic and explicitly requested production transaction gossip passes.
    pub gossip_passes: u64,
    /// Wall time inside the gossip call, including effects.
    pub gossip_ns: u64,
    /// Scheduler CPU time in gossip and its effects.
    pub gossip_cpu_ns: u64,
    /// Cumulative per-kind dispatch costs when packet collection is enabled.
    pub dispatch_cost: [DispatchCost; PACKET_KINDS],
    /// Terminal dispatch outcomes by wire kind, independent of sampled traces.
    pub terminal_outcomes: TerminalOutcomes,
    /// Results of the transaction members that entered native admission.
    pub transaction_members: TransactionMemberOutcomes,
    /// Successful native DAG knowledge effects delivered to the submitting session.
    pub dag_source_known_effects: u64,
}

impl Pipeline {
    /// Starts the production scheduler without a socket listener or discovery.
    pub fn start(
        application: &ProductionApplication,
        sink: BenchmarkSink,
        collector: Option<Arc<PacketCollector>>,
        interval: Duration,
    ) -> Result<Self> {
        let settings = ProductionNetworkSettings {
            socket: (),
            transaction_interval: interval,
            peer_blacklist_timeout: Duration::ZERO,
            disable_peer_blacklist: true,
            transaction_cache_size: 16_384,
            chain_id: 843,
            wallet_secrets: Vec::new(),
            vote_accepting_periods: 1,
            vote_accepting_rounds: 5,
            vote_accepting_steps: 0,
            sync_level_size: 25,
            pressure: PressureConfig::default(),
            discovery: None,
            public_observations: true,
            metrics_enabled: false,
        };
        let observers = ProductionNetworkObservers {
            packets: collector,
            dag: None,
        };
        let host = ProductionNetworkHost::start_inner(
            application,
            settings,
            None,
            observers,
            |(), _, _| Ok((SocketHost::bind_benchmark(32, sink.writer())?, None)),
        )?;
        Ok(Self {
            host,
            client: application.network_client(),
            sink,
        })
    }

    /// Registers a synthetic authenticated session and processes native Status.
    pub fn add_peer(&self, node: NodeId) -> Result<BenchmarkIngress> {
        self.add_peer_at_period(node, 0)
    }

    /// Admits a peer that advertises a specific finalized height.
    pub fn add_peer_at_period(&self, node: NodeId, period: u64) -> Result<BenchmarkIngress> {
        let payload = self
            .client
            .build_status_packet(NetworkStatusPacketBuildRequest {
                initial: true,
                local_pbft_chain_size: period,
                local_pbft_round: 1,
                local_dag_level: 0,
            })?;
        ensure!(payload.status == 0, "could not build benchmark Status");
        let ingress = self
            .host
            .with_worker(|worker| worker.socket.add_benchmark_peer(node))?;
        ensure!(
            matches!(
                ingress.submit(PacketType::StatusPacket, Bytes::from(payload.packet_rlp)),
                BenchmarkAdmission::Queued
            ),
            "benchmark Status did not enter the queue"
        );
        self.barrier(false)?;
        let ready = self.host.with_worker(|worker| {
            Ok(worker.peers.get(&node).is_some_and(|peer| {
                peer.ready
                    && peer.session == *ingress.peer()
                    && worker.socket.is_live(&peer.session)
            }))
        })?;
        ensure!(ready, "benchmark peer did not complete native Status");
        Ok(ingress)
    }

    /// Waits for queued packets, handlers, immediate effects and reservations.
    ///
    /// Stop the producers before calling this method. For a delivery checkpoint,
    /// the scheduler also runs production gossip and seals the completed sink.
    pub fn barrier(&self, deliver: bool) -> Result<PipelineCheckpoint> {
        self.barrier_with_gossip(usize::from(deliver))
    }

    /// Runs the requested number of native gossip passes before sealing the sink.
    /// A zero-pass checkpoint leaves the sink open.
    pub fn barrier_with_gossip(&self, passes: usize) -> Result<PipelineCheckpoint> {
        let (response, result) = channel();
        self.control().send.send(Barrier {
            passes,
            seal: (passes != 0).then(|| self.sink.clone()),
            response,
        })?;
        result
            .recv_timeout(TIMEOUT)
            .context("benchmark scheduler did not complete its checkpoint")?
    }

    /// Returns the number of dispatch completions published by the scheduler.
    pub fn completed(&self) -> u64 {
        self.control().completed.load(Ordering::Acquire)
    }

    /// Takes the native transaction and DAG observations since the preceding read.
    pub fn take_observations(&self) -> Result<Vec<NetworkObservation>> {
        self.host.take_observations()
    }

    /// Returns the production PBFT sync status.
    pub fn sync_status(&self) -> Result<NetworkPbftSyncSnapshot> {
        self.host.sync_status()
    }

    /// Checks whether the exact peer is now marked as knowing the transaction.
    pub fn peer_knows_transaction(&self, peer: &PeerRef, hash: [u8; 32]) -> Result<bool> {
        self.host.with_worker(|worker| {
            Ok(worker.peers.get(&peer.node).is_some_and(|state| {
                state.session == *peer && state.knows(NETWORK_OBJECT_KIND_TRANSACTION, &hash)
            }))
        })
    }

    /// Checks whether the exact peer knows this DAG block.
    pub fn peer_knows_dag(&self, peer: &PeerRef, hash: [u8; 32]) -> Result<bool> {
        self.host.with_worker(|worker| {
            Ok(worker.peers.get(&peer.node).is_some_and(|state| {
                state.session == *peer && state.knows(NETWORK_OBJECT_KIND_DAG_BLOCK, &hash)
            }))
        })
    }

    /// Returns optional CPU measurements for native DAG admission stages.
    pub fn dag_cost_report(&self) -> Result<Option<DagCostReport>> {
        self.host
            .with_worker(|worker| Ok(worker.benchmark_dag_costs.as_deref().cloned()))
    }

    /// Stops and joins the native scheduler.
    pub fn stop(&self) {
        self.host.stop_and_join();
    }

    fn control(&self) -> &SchedulerControl {
        self.host
            .runtime
            .benchmark
            .as_ref()
            .expect("benchmark scheduler")
    }
}

struct Barrier {
    passes: usize,
    seal: Option<BenchmarkSink>,
    response: Sender<Result<PipelineCheckpoint>>,
}

pub(super) struct SchedulerControl {
    send: Sender<Barrier>,
    receive: Mutex<Receiver<Barrier>>,
    completed: AtomicU64,
    pub(super) measure_dispatch: bool,
    pub(super) cpu: Option<usize>,
}

impl SchedulerControl {
    pub(super) fn new(measure_dispatch: bool) -> Result<Self> {
        let cpu = std::env::var("RUSTAXA_PIPELINE_SCHEDULER_CPU")
            .ok()
            .map(|value| value.parse())
            .transpose()
            .context("invalid RUSTAXA_PIPELINE_SCHEDULER_CPU")?;
        let (send, receive) = channel();
        Ok(Self {
            send,
            receive: Mutex::new(receive),
            completed: AtomicU64::new(0),
            measure_dispatch,
            cpu,
        })
    }
}

#[derive(Default)]
pub(super) struct SchedulerSample {
    pending: Option<Barrier>,
    dispatched: u64,
    dispatch_errors: u64,
    gossip_passes: u64,
    gossip_ns: u64,
    gossip_cpu_ns: u64,
    dispatch_cost: [DispatchCost; PACKET_KINDS],
}

impl SchedulerSample {
    pub(super) fn complete(&mut self, control: &SchedulerControl, failed: bool) {
        self.dispatched += 1;
        self.dispatch_errors += u64::from(failed);
        control.completed.store(self.dispatched, Ordering::Release);
    }

    pub(super) fn dispatch(
        &mut self,
        control: &SchedulerControl,
        worker: &mut Worker,
        packet: NetworkEvent,
    ) -> Result<()> {
        if !control.measure_dispatch {
            return worker.dispatch(packet);
        }
        let kind = u8::from(packet.source().packet_type) as usize;
        let cpu = thread_cpu_ns();
        let start = Instant::now();
        benchmark_gate::start();
        let result = worker.dispatch(packet);
        let gate = benchmark_gate::finish();
        let elapsed = start.elapsed().as_nanos() as u64;
        if let Some(cost) = self.dispatch_cost.get_mut(kind) {
            cost.count += 1;
            cost.wall_ns += elapsed;
            cost.gate_ns += gate.wall_ns;
            cost.gate_calls += gate.calls;
            if let Some((before, after)) = cpu.zip(thread_cpu_ns()) {
                cost.cpu_ns += after.saturating_sub(before);
            }
        }
        result
    }

    pub(super) fn gossip(&mut self, worker: &mut Worker) -> Result<()> {
        let cpu = thread_cpu_ns();
        let start = Instant::now();
        let result = worker.gossip_transactions();
        self.gossip_passes += 1;
        self.gossip_ns += start.elapsed().as_nanos() as u64;
        if let Some((before, after)) = cpu.zip(thread_cpu_ns()) {
            self.gossip_cpu_ns += after.saturating_sub(before);
        }
        result
    }

    pub(super) fn checkpoint(
        &mut self,
        control: &SchedulerControl,
        worker: &mut Worker,
        queued: usize,
    ) {
        if queued != 0 {
            return;
        }
        let command = self.pending.take().or_else(|| {
            control
                .receive
                .lock()
                .expect("benchmark receiver")
                .try_recv()
                .ok()
        });
        let Some(command) = command else {
            return;
        };
        // Producers can publish after the scheduler samples depth and before
        // they request the barrier. Recheck when the request is visible.
        let queued = worker.socket.queued_packets();
        if queued != 0 {
            self.pending = Some(command);
            return;
        }
        let result = (|| {
            let bytes = worker.socket.benchmark_retained_bytes();
            let slots = worker.socket.benchmark_retained_slots();
            ensure!(
                bytes == 0 && slots == 0,
                "packet reservations remain at barrier: {slots} slots, {bytes} bytes"
            );
            for _ in 0..command.passes {
                self.gossip(worker)?;
            }
            let outcomes = **worker
                .benchmark_outcomes
                .as_ref()
                .context("benchmark outcomes missing")?;
            let checkpoint = PipelineCheckpoint {
                at: Instant::now(),
                dispatched: self.dispatched,
                dispatch_errors: self.dispatch_errors,
                scheduler_cpu_ns: thread_cpu_ns(),
                queued,
                outstanding_bytes: bytes,
                outstanding_slots: slots,
                gossip_passes: self.gossip_passes,
                gossip_ns: self.gossip_ns,
                gossip_cpu_ns: self.gossip_cpu_ns,
                dispatch_cost: self.dispatch_cost,
                terminal_outcomes: outcomes,
                transaction_members: outcomes.transaction_members,
                dag_source_known_effects: outcomes.dag_source_known_effects,
            };
            if let Some(sink) = command.seal {
                sink.seal_in_place();
            }
            Ok(checkpoint)
        })();
        let _ = command.response.send(result);
    }
}

#[cfg(target_os = "linux")]
fn thread_cpu_ns() -> Option<u64> {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: The operating system writes to the live timespec.
    let result = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) };
    (result == 0).then_some(time.tv_sec as u64 * 1_000_000_000 + time.tv_nsec as u64)
}

#[cfg(not(target_os = "linux"))]
fn thread_cpu_ns() -> Option<u64> {
    None
}

/// Pins the calling benchmark thread to a Linux CPU.
#[cfg(target_os = "linux")]
pub fn pin_current_thread(cpu: usize) -> Result<()> {
    ensure!(
        cpu < libc::CPU_SETSIZE as usize,
        "CPU index exceeds affinity mask"
    );
    // SAFETY: The CPU set and its size match the Linux affinity interface.
    let status = unsafe {
        let mut set: libc::cpu_set_t = std::mem::zeroed();
        libc::CPU_SET(cpu, &mut set);
        libc::sched_setaffinity(0, std::mem::size_of_val(&set), &set)
    };
    if status != 0 {
        return Err(std::io::Error::last_os_error()).context("pin benchmark thread");
    }
    Ok(())
}

/// Reports that benchmark affinity is unavailable on this platform.
#[cfg(not(target_os = "linux"))]
pub fn pin_current_thread(_cpu: usize) -> Result<()> {
    anyhow::bail!("benchmark affinity requires Linux");
}
