use std::{
    collections::BTreeMap,
    sync::{
        Barrier, OnceLock,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::Result;
use rustaxa_execution::production_owner::socket_host::{
    NetworkObservation,
    benchmark::{BenchmarkAdmission, BenchmarkIngress, Pipeline, pin_current_thread},
};
use serde_json::{Value, json};

use super::{
    Case, Input, InputId, Options, PACKET_KINDS,
    results::{rate, since, tails, thread_cpu_ns},
};

use crate::checks::claim_slot;

const STALL_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(super) struct Admission {
    pub(super) offered: u64,
    pub(super) bytes: u64,
    pub(super) queued: u64,
    pub(super) queued_bytes: u64,
    pub(super) ignored: u64,
    pub(super) rejection_bytes: u64,
    pub(super) rejected: BTreeMap<&'static str, u64>,
}

impl Admission {
    fn record(&mut self, result: BenchmarkAdmission, bytes: u64) {
        self.offered += 1;
        self.bytes += bytes;
        match result {
            BenchmarkAdmission::Queued => {
                self.queued += 1;
                self.queued_bytes += bytes;
            }
            BenchmarkAdmission::Ignored => self.ignored += 1,
            BenchmarkAdmission::Rejected(outcome) => {
                self.rejection_bytes += bytes;
                *self.rejected.entry(outcome.label()).or_default() += 1;
            }
        }
    }

    pub(super) fn add(&mut self, other: &Self) {
        self.offered += other.offered;
        self.bytes += other.bytes;
        self.queued += other.queued;
        self.queued_bytes += other.queued_bytes;
        self.ignored += other.ignored;
        self.rejection_bytes += other.rejection_bytes;
        for (&reason, &count) in &other.rejected {
            *self.rejected.entry(reason).or_default() += count;
        }
    }

    pub(super) fn rejected(&self) -> u64 {
        self.rejected.values().sum()
    }

    pub(super) fn report(&self, elapsed_ns: u64) -> Value {
        json!({
            "offered_packets": self.offered,
            "queued_packets": self.queued,
            "rejected_packets": self.rejected(),
            "ignored_packets": self.ignored,
            "offered_payload_bytes": self.bytes,
            "queued_payload_bytes": self.queued_bytes,
            "rejected_payload_bytes": self.rejection_bytes,
            "rejected_by_reason": self.rejected,
            "offered_packets_per_second": rate(self.offered, elapsed_ns),
            "queued_packets_per_second": rate(self.queued, elapsed_ns),
            "rejected_packets_per_second": rate(self.rejected(), elapsed_ns),
        })
    }
}

pub(super) struct Producer {
    pub(super) by_kind: [Admission; PACKET_KINDS],
    cpu_ns: Option<u64>,
    pub(super) end: Instant,
    completed: u64,
    lag_ns: Vec<u64>,
    pub(super) observations: Vec<NetworkObservation>,
    pub(super) offered_at: Vec<(InputId, Instant)>,
}

pub(super) struct Phase {
    pub(super) observations_before_start: Vec<NetworkObservation>,
    pub(super) start: Instant,
    pub(super) before_completed: u64,
    pub(super) producers: Vec<Producer>,
}

impl Phase {
    pub(super) fn end(&self) -> &Producer {
        self.producers
            .iter()
            .max_by_key(|producer| producer.end)
            .expect("at least one producer")
    }

    pub(super) fn aggregate(&self) -> Admission {
        let mut total = Admission::default();
        for producer in &self.producers {
            for counts in &producer.by_kind {
                total.add(counts);
            }
        }
        total
    }

    pub(super) fn cpu_ns(&self) -> Option<u64> {
        self.producers.iter().map(|producer| producer.cpu_ns).sum()
    }

    pub(super) fn completions(&self) -> u64 {
        self.end().completed - self.before_completed
    }

    pub(super) fn report(&mut self) -> Value {
        let elapsed = since(self.start, self.end().end);
        let completions = self.completions();
        let admission = self.aggregate();
        let mut lag = self
            .producers
            .iter_mut()
            .flat_map(|producer| std::mem::take(&mut producer.lag_ns))
            .collect::<Vec<_>>();
        json!({
            "elapsed_ns": elapsed,
            "ingress": admission.report(elapsed),
            "dispatch_completions_during_offer": completions,
            "dispatch_completions_during_offer_per_second": rate(completions, elapsed),
            "total_producer_thread_cpu_ns": self.cpu_ns(),
            "producer_thread_cpu_ns": self.producers.iter().map(|producer| producer.cpu_ns).collect::<Vec<_>>(),
            "pacing_lag": tails(&mut lag),
        })
    }
}

pub(super) fn offer(
    pipeline: &Pipeline,
    ingress: &[BenchmarkIngress],
    inputs: Vec<Input>,
    options: &Options,
    claimed: &AtomicU64,
) -> Result<Phase> {
    let dag = options.case.is_dag();
    let single_packet_groups = dag || options.case.is_tx_diagnostic() || options.case.is_vote();
    let workers = if single_packet_groups {
        1
    } else {
        ingress.len().min(inputs.len() / (options.copies + 2))
    };
    let width = if single_packet_groups {
        1
    } else {
        options.copies + 2
    };
    let mut partitions = (0..workers)
        .map(|_| Vec::with_capacity(inputs.len().div_ceil(workers)))
        .collect::<Vec<_>>();
    for (index, input) in inputs.into_iter().enumerate() {
        partitions[index / width % workers].push((index, input));
    }
    let ready = Barrier::new(workers + 1);
    let start = OnceLock::new();
    let (started, before_completed, observations_before_start, producers) =
        thread::scope(|scope| -> Result<_> {
            let handles = ingress
                .iter()
                .zip(partitions)
                .enumerate()
                .map(|(owner, (source, inputs))| {
                    let (ready, start) = (&ready, &start);
                    scope.spawn(move || -> Result<Producer> {
                        let pin = options
                            .producer_cpus
                            .get(owner)
                            .copied()
                            .map(pin_current_thread)
                            .transpose();
                        let mut producer = Producer {
                            by_kind: Default::default(),
                            cpu_ns: None,
                            end: Instant::now(),
                            completed: 0,
                            lag_ns: Vec::with_capacity(if options.rate.is_some() {
                                inputs.len()
                            } else {
                                0
                            }),
                            observations: Vec::new(),
                            offered_at: Vec::with_capacity(if options.exact {
                                inputs.len()
                            } else {
                                0
                            }),
                        };
                        ready.wait();
                        let start = *start.wait();
                        pin?;
                        let cpu = thread_cpu_ns();
                        for (local_index, (index, input)) in inputs.into_iter().enumerate() {
                            if options.case == Case::Fresh && local_index % 32 == 0 {
                                producer.observations.extend(pipeline.take_observations()?);
                            }
                            if let Some(rate) = options.rate {
                                let deadline = start
                                    + Duration::from_nanos(index as u64 * 1_000_000_000 / rate);
                                let now = Instant::now();
                                if now < deadline {
                                    thread::sleep(deadline - now);
                                }
                                producer.lag_ns.push(since(deadline, Instant::now()));
                            } else {
                                claim_slot(
                                    claimed,
                                    options.in_flight,
                                    || pipeline.completed(),
                                    STALL_TIMEOUT,
                                )?;
                            }
                            if options.exact {
                                producer.offered_at.push((input.id(), Instant::now()));
                            }
                            let bytes = input.payload.len() as u64;
                            let source = if dag {
                                &ingress[options.dag_source(index)]
                            } else {
                                source
                            };
                            let admission = source.submit(input.kind, input.payload);
                            if options.rate.is_none()
                                && !matches!(admission, BenchmarkAdmission::Queued)
                            {
                                claimed.fetch_sub(1, Relaxed);
                            }
                            producer.by_kind[usize::from(u8::from(input.kind))]
                                .record(admission, bytes);
                        }
                        producer.completed = pipeline.completed();
                        producer.end = Instant::now();
                        producer.cpu_ns = thread_cpu_ns()
                            .zip(cpu)
                            .map(|(after, before)| after - before);
                        Ok(producer)
                    })
                })
                .collect::<Vec<_>>();
            ready.wait();
            let observations_before_start = pipeline.take_observations();
            let before_completed = pipeline.completed();
            let started = Instant::now();
            start.set(started).expect("one phase start");
            let producers = handles
                .into_iter()
                .map(|handle| {
                    handle
                        .join()
                        .map_err(|_| anyhow::anyhow!("Packet producer panicked"))?
                })
                .collect::<Result<Vec<_>>>()?;
            Ok((
                started,
                before_completed,
                observations_before_start?,
                producers,
            ))
        })?;
    Ok(Phase {
        observations_before_start,
        start: started,
        before_completed,
        producers,
    })
}
