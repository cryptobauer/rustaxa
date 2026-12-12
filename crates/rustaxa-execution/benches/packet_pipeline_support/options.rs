//! Packet benchmark cases and validation of workload parameters.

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
    TxWarmKnown,
    TxOverCapacityKnown,
    TxFresh,
    TxMixed,
    VoteFresh,
    VoteRepeated,
    VoteEvicted,
    DagTransactions,
    DagRepeated,
    DagFresh,
    DagMixed,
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
            Self::TxWarmKnown => "tx-warm-known",
            Self::TxOverCapacityKnown => "tx-over-capacity-known",
            Self::TxFresh => "tx-fresh",
            Self::TxMixed => "tx-mixed",
            Self::VoteFresh => "vote-fresh",
            Self::VoteRepeated => "vote-repeated",
            Self::VoteEvicted => "vote-evicted",
            Self::DagTransactions => "dag-transactions",
            Self::DagRepeated => "dag-repeated",
            Self::DagFresh => "dag-fresh",
            Self::DagMixed => "dag-mixed",
            Self::MixedPriorities => "mixed-priorities",
            Self::Sync => "sync",
            Self::SinkControl => "sink-control",
        }
    }

    pub(super) const fn is_vote(self) -> bool {
        matches!(
            self,
            Self::VoteFresh | Self::VoteRepeated | Self::VoteEvicted
        )
    }

    pub(super) const fn is_dag(self) -> bool {
        matches!(self, Self::DagRepeated | Self::DagFresh | Self::DagMixed)
    }

    pub(super) const fn is_tx_diagnostic(self) -> bool {
        matches!(
            self,
            Self::TxWarmKnown | Self::TxOverCapacityKnown | Self::TxFresh | Self::TxMixed
        )
    }
}

pub(super) const TX_CAPACITY_GROUPS: usize = 384;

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
        let mut copies = None;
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
                        "packet_pipeline --case smoke|steady|paced|fresh|dag-transactions|dag-repeated|dag-fresh|dag-mixed|mixed-priorities|sync|sink-control\n\
                         Vote diagnostics use --case vote-fresh|vote-repeated|vote-evicted.\n\
                         Transaction diagnostics use --case tx-warm-known|tx-over-capacity-known|tx-fresh|tx-mixed --senders 1|4|8.\n\
                         --trials N --groups N --warmup-groups N --unique-groups N --senders N --copies N\n\
                         --producers N --sinks N --rate N --in-flight N --gossip-ms N\n\
                         For dag-fresh and dag-mixed, --rate sets offered unique blocks per second.\n\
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
                        "tx-warm-known" => Case::TxWarmKnown,
                        "tx-over-capacity-known" => Case::TxOverCapacityKnown,
                        "tx-fresh" => Case::TxFresh,
                        "tx-mixed" => Case::TxMixed,
                        "vote-fresh" => Case::VoteFresh,
                        "vote-repeated" => Case::VoteRepeated,
                        "vote-evicted" => Case::VoteEvicted,
                        "dag-transactions" => Case::DagTransactions,
                        "dag-repeated" => Case::DagRepeated,
                        "dag-fresh" => Case::DagFresh,
                        "dag-mixed" => Case::DagMixed,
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
                "--copies" => copies = Some(next()?.parse()?),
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
            Case::TxWarmKnown => 1_024,
            Case::TxOverCapacityKnown => TX_CAPACITY_GROUPS,
            Case::TxFresh | Case::TxMixed => 128,
            Case::VoteFresh | Case::VoteRepeated => 256,
            Case::VoteEvicted => 384,
            Case::SinkControl => 100_000,
            Case::Sync => 1,
            Case::DagRepeated => 1_024,
            Case::DagFresh | Case::DagMixed => 256,
            _ => DEFAULT_GROUPS,
        });
        let fresh = case == Case::Fresh;
        let dag = case.is_dag();
        let tx = case.is_tx_diagnostic();
        let copies = copies.unwrap_or(match case {
            Case::DagRepeated | Case::DagFresh => 1,
            Case::DagMixed => 3,
            Case::VoteFresh | Case::VoteEvicted => 1,
            Case::VoteRepeated => 3,
            _ if tx => 1,
            _ => 2,
        });

        let unique_groups = unique_groups.unwrap_or_else(|| match case {
            Case::DagRepeated | Case::TxWarmKnown => 1,
            Case::VoteFresh
            | Case::VoteRepeated
            | Case::VoteEvicted
            | Case::DagFresh
            | Case::DagMixed
            | Case::Fresh
            | Case::TxOverCapacityKnown
            | Case::TxFresh
            | Case::TxMixed => groups,
            _ => groups.min(DEFAULT_GROUPS),
        });
        let warmup_groups = warmup_groups.unwrap_or(if fresh {
            4
        } else if load {
            128
        } else {
            0
        });
        let senders = senders.unwrap_or(if fresh { unique_groups } else { 1 });
        let rate = match case {
            Case::Paced => Some(rate.unwrap_or(1_000)),
            Case::DagFresh | Case::VoteFresh | Case::VoteRepeated => rate,
            Case::DagMixed => Some(rate.unwrap_or(250)),
            _ => {
                ensure!(
                    rate.is_none(),
                    "--rate requires paced, DAG or vote profiles"
                );
                None
            }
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
            tx || (1..=unique_groups).contains(&senders),
            "Senders must be in 1..={unique_groups}"
        );
        let unique_batches = if fresh {
            unique_groups * 2 + warmup_groups * 2
        } else {
            unique_groups
        };
        ensure!(
            dag || case.is_vote() || unique_batches * BATCH_SIZE <= 5_500,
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
        if dag {
            let (expected_unique_groups, valid_copies, max_groups) = match case {
                Case::DagRepeated => (1, copies == 1 && groups >= 2, 100_000),
                Case::DagFresh => (groups, copies == 1, 512),
                Case::DagMixed => (groups, copies >= 2, 512),
                _ => unreachable!(),
            };
            ensure!(
                unique_groups == expected_unique_groups && valid_copies && groups <= max_groups,
                "Invalid group or copy count for {}",
                case.name()
            );
            ensure!(
                warmup_groups == 0 && producers == 1 && senders == 1 && interval_ms.is_none(),
                "DAG workloads require one producer, one signer, no warmup groups and the default gossip interval"
            );
            distinct_buffers = true;
        }
        let rate = if dag {
            rate.map(|value| value * copies as u64)
        } else {
            rate
        };
        if case == Case::Sync {
            ensure!(
                groups == 1 && warmup_groups == 0 && producers == 1 && sinks == 1,
                "The sync case requires one group, one producer and one peer"
            );
        }
        if case.is_vote() {
            ensure!(
                groups <= 512
                    && unique_groups == groups
                    && warmup_groups == 0
                    && senders == 1
                    && producers == 1
                    && ((case == Case::VoteFresh && copies == 1)
                        || (case == Case::VoteRepeated && copies > 1)
                        || (case == Case::VoteEvicted && copies == 1 && groups >= 384)),
                "Invalid vote profile parameters"
            );
            distinct_buffers = true;
        }
        if tx {
            ensure!(
                matches!(senders, 1 | 4 | 8),
                "Transaction diagnostics require one, four or eight senders"
            );
            ensure!(
                copies == 1 && producers == 1 && warmup_groups == 0 && interval_ms.is_none(),
                "Transaction diagnostics require one copy, one producer and the default gossip interval"
            );
            let valid_groups = match case {
                Case::TxWarmKnown => unique_groups == 1 && groups <= 4_096,
                Case::TxOverCapacityKnown => {
                    unique_groups == groups && groups == TX_CAPACITY_GROUPS
                }
                _ => unique_groups == groups && groups <= 512,
            };
            ensure!(valid_groups, "Invalid group count for {}", case.name());
            distinct_buffers = true;
        }
        ensure!(
            senders == 1 || tx || matches!(case, Case::Steady | Case::Paced | Case::Fresh),
            "Multiple senders require the steady, paced, fresh or transaction diagnostic case"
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
        collector |= exact && !dag && case != Case::SinkControl;
        exact |= dag || tx || case.is_vote();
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

    pub(super) fn dag_source(&self, index: usize) -> usize {
        match self.case {
            Case::DagRepeated => index % 2,
            Case::DagMixed => usize::from(!index.is_multiple_of(self.copies)),
            _ => 0,
        }
    }

    pub(super) fn parameters(&self) -> Value {
        if self.case.is_dag() {
            return json!({
                "groups": self.groups,
                "distinct_dag_blocks": self.unique_groups,
                "copies_per_group": self.copies,
                "distinct_input_backing_buffers": self.distinct_buffers,
                "producer_threads": self.producers,
                "producer_cpus": self.producer_cpus,
                "scheduler_cpu": std::env::var("RUSTAXA_PIPELINE_SCHEDULER_CPU").ok().and_then(|value| value.parse::<usize>().ok()),
                "source_sessions": 2,
                "sink_sessions": self.sinks,
                "target_unique_dag_blocks_per_second": self.rate.map(|rate| rate / self.copies as u64),
                "target_packets_per_second": self.rate,
                "max_in_flight": self.rate.is_none().then_some(self.in_flight),
                "sink_mode": "exact",
                "packet_collector": self.collector,
            });
        }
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
            "source_sessions": self.producers + usize::from(matches!(self.case, Case::TxWarmKnown | Case::TxOverCapacityKnown | Case::TxMixed)),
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
