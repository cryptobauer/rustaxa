//! Timing and allocation measurements for each packet benchmark trial.

use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    process::Command,
    sync::OnceLock,
    time::{Duration, Instant},
};

use anyhow::Result;
use rustaxa_execution::production_owner::socket_host::benchmark::{
    Pipeline, PipelineCheckpoint, SinkCounts, SinkSnapshot,
};
use rustaxa_network::{packet::PacketType, telemetry::PacketSnapshot};
use serde_json::{Value, json};

pub fn write(row: &Value) -> Result<()> {
    let mut output = io::stdout().lock();
    serde_json::to_writer(&mut output, row)?;
    writeln!(output)?;
    Ok(())
}

pub fn row(case: &str, trial: usize, parameters: Value) -> Value {
    static METADATA: OnceLock<Value> = OnceLock::new();
    let metadata = METADATA.get_or_init(|| {
        let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
        let cpuinfo = fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
        let revision =
            std::env::var("RUSTAXA_PIPELINE_REVISION").ok().or_else(|| command("git", &["rev-parse", "HEAD"]));
        json!({
            "revision": revision,
            "working_tree_dirty": command("git", &["status", "--porcelain"]).map(|status| !status.is_empty()),
            "compiler": command("rustc", &["--version"]),
            "profile": std::env::var("RUSTAXA_PIPELINE_PROFILE").unwrap_or_else(|_| if cfg!(debug_assertions) { "debug".into() } else { "bench".into() }),
            "debug_assertions": cfg!(debug_assertions),
            "required_features": ["packet_pipeline_bench"],
            "platform": std::env::consts::OS,
            "architecture": std::env::consts::ARCH,
            "kernel": command("uname", &["-r"]),
            "cpu_model": field(&cpuinfo, "model name").or_else(|| field(&cpuinfo, "Hardware")),
            "allowed_cpus": field(&status, "Cpus_allowed_list"),
            "available_parallelism": std::thread::available_parallelism().ok().map(usize::from),
        })
    });
    json!({
        "schema_version": 1,
        "benchmark": "rustaxa.packet_pipeline",
        "case": case,
        "trial": trial,
        "parameters": parameters,
        "build_and_host": metadata,
    })
}

fn command(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn field<'a>(record: &'a str, name: &str) -> Option<&'a str> {
    record.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        (key.trim() == name).then(|| value.trim())
    })
}

pub fn ns(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}

pub fn since(start: Instant, end: Instant) -> u64 {
    ns(end.saturating_duration_since(start))
}

pub fn rate(count: u64, time_ns: u64) -> Option<f64> {
    (time_ns != 0).then(|| count as f64 * 1_000_000_000.0 / time_ns as f64)
}

pub fn per_item(time_ns: Option<u64>, count: u64) -> Option<f64> {
    time_ns
        .filter(|_| count != 0)
        .map(|time| time as f64 / count as f64)
}

pub fn tails(values: &mut [u64]) -> Value {
    values.sort_unstable();
    let percentile = |n: usize| {
        values
            .len()
            .checked_mul(n)
            .and_then(|size| size.div_ceil(100).checked_sub(1))
            .map(|index| values[index])
    };
    json!({
        "samples": values.len(),
        "p50_ns": percentile(50),
        "p95_ns": percentile(95),
        "p99_ns": percentile(99),
        "max_ns": values.last(),
    })
}

pub fn collector(snapshot: PacketSnapshot) -> Value {
    let mut queue: [Vec<u64>; 3] = Default::default();
    let mut handler = BTreeMap::<_, Vec<_>>::new();
    for trace in snapshot
        .traces
        .iter()
        .filter(|trace| trace.complete && trace.source.packet_type != PacketType::StatusPacket)
    {
        for stage in &trace.stages {
            let duration = (stage.end_us - stage.start_us) * 1_000;
            match (stage.from, stage.to) {
                ("packet_queue", "scheduler") => queue[trace.priority].push(duration),
                ("dispatcher", "native_handler") => {
                    handler.entry(trace.kind).or_default().push(duration)
                }
                _ => (),
            }
        }
    }
    json!({
        "retained_traces": snapshot.traces.len(),
        "trace_capacity": snapshot.sample_limit,
        "capture_drops": snapshot.capture_drops,
        "trace_timestamp_resolution_ns": 1_000,
        "tail_cohort": "recent_completed_traces_retained_at_delivery",
        "queue_wait_by_priority": {
            "high": tails(&mut queue[0]),
            "medium": tails(&mut queue[1]),
            "low": tails(&mut queue[2]),
        },
        "handler_time_by_kind": handler.into_iter().map(|(kind, mut samples)| (kind, tails(&mut samples))).collect::<BTreeMap<_, _>>(),
        "queue_depth": snapshot.queue_depth,
        "traffic": snapshot.rows.into_iter().filter(|row| row.received != 0 || row.outbound != 0).map(|row| json!({
            "kind": row.kind,
            "version": row.version,
            "priority": row.priority,
            "received": row.received,
            "queued": row.admitted,
            "physical_socket_writes": row.outbound,
            "outcomes": row.outcomes,
        })).collect::<Vec<_>>(),
    })
}

pub fn sink(snapshot: &SinkSnapshot, started: Instant) -> Value {
    let counts = |counts: &SinkCounts| {
        json!({
            "accepted": counts.accepted,
            "failed": counts.failed,
            "accepted_bytes": counts.accepted_bytes,
            "failed_bytes": counts.failed_bytes,
        "accepted_transaction_members": counts.transaction_members,
            "last_accept_ns": counts.last_accepted_at.map(|at| since(started, at)),
        })
    };
    json!({
        "total": counts(&snapshot.total),
        "first_accept_ns": snapshot.first_accepted_at.map(|at| since(started, at)),
        "last_accept_ns": snapshot.last_accepted_at.map(|at| since(started, at)),
        "by_wire_kind": snapshot.by_kind.iter().map(|(kind, value)| (*kind, counts(value))).collect::<BTreeMap<_, _>>(),
        "by_destination_and_wire_kind": snapshot.by_destination_kind.iter().map(|(((node, session), kind), value)| json!({
            "node": format!("{:#x}", node.0),
            "session": session,
            "wire_kind": kind,
            "counts": counts(value),
        })).collect::<Vec<_>>(),
        "by_destination": snapshot.by_destination.iter().map(|((node, session), value)| json!({
            "node": format!("{:#x}", node.0),
            "session": session,
            "counts": counts(value),
        })).collect::<Vec<_>>(),
    })
}

pub fn thread_cpu_ns() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let mut time = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: The operating system writes to the live timespec.
        if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) } == 0 {
            return Some(ns(Duration::new(
                time.tv_sec.try_into().ok()?,
                time.tv_nsec.try_into().ok()?,
            )));
        }
    }
    None
}

pub fn dispatch_cost(before: &PipelineCheckpoint, after: &PipelineCheckpoint) -> Value {
    json!(
        after
            .dispatch_cost
            .iter()
            .zip(before.dispatch_cost)
            .enumerate()
            .filter_map(|(id, (after, before))| {
                let count = after.count - before.count;
                (count != 0).then(|| {
                    json!({
                        "wire_kind": id,
                        "packets": count,
                        "wall_ns": after.wall_ns - before.wall_ns,
                        "thread_cpu_ns": after.cpu_ns - before.cpu_ns,
                        "mutation_gate_calls": after.gate_calls - before.gate_calls,
                        "mutation_gate_wall_ns": after.gate_ns - before.gate_ns,
                    })
                })
            })
            .collect::<Vec<_>>()
    )
}

pub fn add_allocations(
    row: &mut Value,
    before: &PipelineCheckpoint,
    admission: &PipelineCheckpoint,
    delivery: Option<&PipelineCheckpoint>,
) {
    fn delta(before: &PipelineCheckpoint, after: &PipelineCheckpoint) -> Option<Value> {
        let [before_calls, before_bytes] = before.scheduler_allocations?;
        let [after_calls, after_bytes] = after.scheduler_allocations?;
        Some(json!({
            "calls": after_calls - before_calls,
            "requested_bytes": after_bytes - before_bytes,
        }))
    }

    if let Some(admission_sample) = delta(before, admission) {
        row["scheduler_allocations"] = json!({
            "admission": admission_sample,
            "delivery_after_admission": delivery.and_then(|end| delta(admission, end)),
        });
    }
}

pub fn add_dag_cost_report(row: &mut Value, pipeline: &Pipeline) -> Result<()> {
    if let Some(report) = pipeline.dag_cost_report()? {
        row["dag_cost_report"] = json!(
            report
                .rows()
                .map(|(outcome, stage, calls, cpu_ns)| json!({
                    "outcome": outcome,
                    "stage": stage,
                    "calls": calls,
                    "cpu_ns": cpu_ns,
                }))
                .collect::<Vec<_>>()
        );
    }
    Ok(())
}

pub fn add_cost_reports(row: &mut Value, pipeline: &Pipeline) -> Result<()> {
    add_dag_cost_report(row, pipeline)?;
    if let Some(report) = pipeline.transaction_cost_report()? {
        row["transaction_cost_report"] = report.to_json();
    }
    if let Some(report) = pipeline.vote_cost_report() {
        row["vote_cost_report"] = report;
    }
    Ok(())
}
