use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use super::{BATCH_SIZE, DEFAULT_GROUPS, results::ns};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Case {
    Smoke,
    Steady,
    Paced,
    Fresh,
    DagTransactions,
    MixedPriorities,
    Sync,
    SinkControl,
}

impl Case {
    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::Smoke => "smoke",
            Self::Steady => "steady",
            Self::Paced => "paced",
            Self::Fresh => "fresh",
            Self::DagTransactions => "dag-transactions",
            Self::MixedPriorities => "mixed-priorities",
            Self::Sync => "sync",
            Self::SinkControl => "sink-control",
        }
    }
}

pub struct Options {
    pub(super) case: Case,
    pub trials: usize,
    pub(super) groups: usize,
    pub(super) warmup_groups: usize,
    pub(super) unique_groups: usize,
    pub(super) senders: usize,
    pub(super) copies: usize,
    pub(super) producers: usize,
    pub(super) sinks: usize,
    pub(super) rate: Option<u64>,
    pub(super) in_flight: u64,
    pub(super) gossip_interval: Duration,
    pub(super) exact: bool,
    pub(super) collector: bool,
    pub(super) allow_overload: bool,
    pub(super) distinct_buffers: bool,
    pub(super) producer_cpus: Vec<usize>,
}

impl Options {
    pub fn parse(mut arguments: impl Iterator<Item = String>) -> Result<Option<Self>> {
        let mut case = Case::Smoke;
        let mut groups = None;
        let mut warmup_groups = None;
        let mut unique_groups = None;
        let mut trials = 1;
        let mut senders = None;
        let mut copies = 2;
        let mut producers = 1;
        let mut sinks = 1;
        let mut rate = None;
        let mut in_flight = 64;
        let mut interval_ms = None;
        let mut exact = false;
        let mut collector = false;
        let mut allow_overload = false;
        let mut distinct_buffers = false;
        while let Some(argument) = arguments.next() {
            let mut next = || {
                arguments
                    .next()
                    .with_context(|| format!("Missing value for {argument}"))
            };
            match argument.as_str() {
                "--bench" => (),
                "--help" | "-h" => {
                    println!(
                        "packet_pipeline --case smoke|steady|paced|fresh|dag-transactions|mixed-priorities|sync|sink-control\n\
                         --trials N --groups N --warmup-groups N --unique-groups N --senders N --copies N\n\
                         --producers N --sinks N --rate N --in-flight N --gossip-ms N\n\
                         --collector --exact --allow-overload --distinct-buffers\n\
                         RUSTAXA_PIPELINE_STATE selects the parent directory for temporary databases.\n\
                         RUSTAXA_PIPELINE_SCHEDULER_CPU and RUSTAXA_PIPELINE_PRODUCER_CPUS select CPU affinity."
                    );
                    return Ok(None);
                }
                "--case" => {
                    let value = next()?;
                    case = match value.as_str() {
                        "smoke" => Case::Smoke,
                        "steady" => Case::Steady,
                        "paced" => Case::Paced,
                        "fresh" => Case::Fresh,
                        "dag-transactions" => Case::DagTransactions,
                        "mixed-priorities" => Case::MixedPriorities,
                        "sync" => Case::Sync,
                        "sink-control" => Case::SinkControl,
                        _ => bail!("Unknown case {value}"),
                    };
                }
                "--groups" => groups = Some(next()?.parse()?),
                "--warmup-groups" => warmup_groups = Some(next()?.parse()?),
                "--unique-groups" => unique_groups = Some(next()?.parse()?),
                "--trials" => trials = next()?.parse()?,
                "--senders" => senders = Some(next()?.parse()?),
                "--copies" => copies = next()?.parse()?,
                "--producers" => producers = next()?.parse()?,
                "--sinks" => sinks = next()?.parse()?,
                "--rate" => rate = Some(next()?.parse()?),
                "--in-flight" => in_flight = next()?.parse()?,
                "--gossip-ms" => interval_ms = Some(next()?.parse()?),
                "--exact" => exact = true,
                "--collector" => collector = true,
                "--allow-overload" => allow_overload = true,
                "--distinct-buffers" => distinct_buffers = true,
                _ => bail!("Unknown argument {argument}. Use --help for available arguments."),
            }
        }
        let load = matches!(case, Case::Steady | Case::Paced);
        let groups = groups.unwrap_or(match case {
            Case::Steady | Case::Paced => 4_096,
            Case::Fresh => 336,
            Case::SinkControl => 100_000,
            Case::Sync => 1,
            _ => DEFAULT_GROUPS,
        });
        let fresh = case == Case::Fresh;
        let unique_groups = unique_groups.unwrap_or(if fresh {
            groups
        } else {
            groups.min(DEFAULT_GROUPS)
        });
        let warmup_groups = warmup_groups.unwrap_or(if fresh {
            4
        } else if load {
            128
        } else {
            0
        });
        let senders = senders.unwrap_or(if fresh { unique_groups } else { 1 });
        let rate = if case == Case::Paced {
            Some(rate.unwrap_or(1_000))
        } else {
            ensure!(rate.is_none(), "--rate requires the paced case");
            None
        };
        ensure!(
            (1..=1_000_000).contains(&groups) && warmup_groups <= 1_000_000,
            "Group count is outside the supported range"
        );
        ensure!(
            (1..=groups).contains(&unique_groups),
            "Distinct group count must be in 1..={groups}"
        );
        ensure!(
            (1..=unique_groups).contains(&senders),
            "Senders must be in 1..={unique_groups}"
        );
        let unique_batches = if fresh {
            unique_groups * 2 + warmup_groups * 2
        } else {
            unique_groups
        };
        ensure!(
            unique_batches * BATCH_SIZE <= 5_500,
            "The production gossip snapshot covers at most 5500 live fixture members"
        );
        if fresh {
            ensure!(
                copies == 2 && unique_groups == groups && warmup_groups > 0,
                "The fresh case requires two unique batches per group and a separate warm-up"
            );
        }
        ensure!(
            (1..=16).contains(&copies)
                && (1..=8).contains(&producers)
                && (1..=6).contains(&sinks)
                && trials > 0,
            "Invalid copies, producer, sink or trial count"
        );
        ensure!(
            !allow_overload || case == Case::Paced,
            "--allow-overload requires the paced case"
        );
        ensure!(
            rate.is_none_or(|value| (1..=1_000_000_000).contains(&value)),
            "Rate must be in 1..=1000000000"
        );
        ensure!(
            (1..=128).contains(&in_flight),
            "In-flight limit must be in 1..=128"
        );
        ensure!(
            interval_ms.is_none_or(|value| (1..=86_400_000).contains(&value)),
            "Gossip interval must be in 1..=86400000 milliseconds"
        );
        if case == Case::Sync {
            ensure!(
                groups == 1 && warmup_groups == 0 && producers == 1 && sinks == 1,
                "The sync case requires one group, one producer and one peer"
            );
        }
        ensure!(
            senders == 1 || matches!(case, Case::Steady | Case::Paced | Case::Fresh),
            "Multiple senders require the steady, paced or fresh case"
        );
        if case == Case::MixedPriorities {
            ensure!(
                copies >= 2,
                "The mixed-priorities case replaces one repeated transaction packet with a DAG sync request"
            );
        }
        ensure!(
            case == Case::SinkControl || (groups + warmup_groups) * (copies + 2) <= 1_000_000,
            "The fixture supports at most 1000000 input packets"
        );
        exact |= matches!(
            case,
            Case::Smoke | Case::DagTransactions | Case::MixedPriorities | Case::Sync
        );
        collector |= exact && case != Case::SinkControl;
        ensure!(
            !(exact && allow_overload),
            "Exact output checks require a lossless run"
        );
        let producer_cpus = std::env::var("RUSTAXA_PIPELINE_PRODUCER_CPUS")
            .ok()
            .map_or(Ok(Vec::new()), |cpus| {
                cpus.split(',')
                    .map(|cpu| cpu.trim().parse())
                    .collect::<Result<Vec<usize>, _>>()
            })?;
        ensure!(
            producer_cpus.is_empty() || producer_cpus.len() == producers,
            "Set one CPU for each producer in RUSTAXA_PIPELINE_PRODUCER_CPUS"
        );
        Ok(Some(Self {
            case,
            trials,
            groups,
            warmup_groups,
            unique_groups,
            copies,
            senders,
            producers,
            sinks,
            rate,
            in_flight,
            gossip_interval: Duration::from_millis(interval_ms.unwrap_or(3_600_000)),
            exact,
            collector,
            allow_overload,
            distinct_buffers,
            producer_cpus,
        }))
    }

    pub(super) fn parameters(&self) -> Value {
        json!({
            "groups": self.groups,
            "warmup_groups": self.warmup_groups,
            "distinct_transaction_batches": if self.case == Case::Fresh { self.unique_groups * 2 } else { self.unique_groups },
            "measured_signing_accounts": self.senders,
            "distinct_input_backing_buffers": self.distinct_buffers,
            "transaction_copies_per_group": self.copies,
            "transaction_members_per_batch": BATCH_SIZE,
            "producer_threads": self.producers,
            "producer_cpus": self.producer_cpus,
            "scheduler_cpu": std::env::var("RUSTAXA_PIPELINE_SCHEDULER_CPU").ok().and_then(|value| value.parse::<usize>().ok()),
            "source_sessions": self.producers,
            "sink_sessions": self.sinks,
            "target_packets_per_second": self.rate,
            "max_in_flight": self.rate.is_none().then_some(self.in_flight),
            "periodic_gossip_interval_ns": ns(self.gossip_interval),
            "allow_overload": self.allow_overload,
            "sink_mode": if self.exact { "exact" } else { "counters" },
            "packet_collector": self.collector,
        })
    }
}
