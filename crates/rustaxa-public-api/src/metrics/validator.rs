//! Collector state and durable progress for one running validator.

use std::fmt::Write;
use std::time::{SystemTime, UNIX_EPOCH};

use rustaxa_consensus::{
    ConsensusLiveStatus, ConsensusVoteStatus, DagMetricsSnapshot, PoolEvictionCounts,
    ValidatorParticipationStatus, ValidatorRoundStatus, ValidatorVoteCounts, ValidatorVoteOutcomes,
};
use rustaxa_execution::production_owner::SigningFailureCounts;

use super::exposition::{FloatValue, write_counter, write_family, write_gauge};
use super::operations::write_outcomes;

#[derive(Clone, Copy)]
pub(crate) enum Collector {
    Network,
    Consensus,
    VoteWeight,
    Pool,
    Dag,
    Sync,
    PacketQueue,
    FinalizedDetail,
    PbftQuorum,
}

impl Collector {
    pub(crate) const COUNT: usize = Self::ALL.len();

    const ALL: [Self; 9] = [
        Self::Network,
        Self::Consensus,
        Self::VoteWeight,
        Self::Pool,
        Self::Dag,
        Self::Sync,
        Self::PacketQueue,
        Self::FinalizedDetail,
        Self::PbftQuorum,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Network => "network",
            Self::Consensus => "consensus",
            Self::VoteWeight => "vote_weight",
            Self::Pool => "pool",
            Self::Dag => "dag",
            Self::Sync => "sync",
            Self::PacketQueue => "packet_queue",
            Self::FinalizedDetail => "finalized_detail",
            Self::PbftQuorum => "pbft_quorum",
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct CollectorState {
    pub(crate) last_success: Option<f64>,
    pub(crate) errors: u64,
}

#[derive(Clone, Copy)]
pub(crate) struct Network {
    pub(crate) peers: u64,
    pub(crate) discovered: u64,
    pub(crate) syncing_seconds: u64,
}

#[derive(Clone, Copy)]
pub(crate) struct Pool {
    pub(crate) queued: u64,
    pub(crate) gas_price: f64,
    pub(crate) non_finalized: u64,
    pub(crate) non_proposable_over_limit: bool,
    pub(crate) evictions: PoolEvictionCounts,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Validator {
    pub(crate) network: Option<Network>,
    pub(crate) consensus: Option<ConsensusLiveStatus>,
    pub(crate) votes: Option<ConsensusVoteStatus>,
    pub(crate) vote_counts: ValidatorVoteCounts,
    pub(crate) vote_outcomes: ValidatorVoteOutcomes,
    pub(crate) pbft_round: Option<ValidatorRoundStatus>,
    pub(crate) participation: ValidatorParticipationStatus,
    pub(crate) signing_failures: SigningFailureCounts,
    pub(crate) pool: Option<Pool>,
    pub(crate) dag: Option<DagMetricsSnapshot>,
    pub(crate) sync_active: Option<bool>,
    pub(crate) sync_target_period: Option<u64>,
    pub(crate) packet_queue: Option<(u64, u64)>,
    pub(crate) finalized_period: Option<u64>,
    pub(crate) finalization_advances: u64,
    pub(crate) last_advance: Option<f64>,
    pub(crate) collectors: [CollectorState; Collector::COUNT],
}

pub(crate) fn unix_seconds() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

pub(super) fn write_legacy_status(text: &mut String, validator: &Validator) {
    if let Some(network) = validator.network {
        write_gauge(
            text,
            "network_peers_count",
            "Count of peers that node is connected to",
            network.peers,
        );
        write_gauge(
            text,
            "network_discovered_peers_count",
            "Count of discovered peers",
            network.discovered,
        );
        write_gauge(
            text,
            "network_syncing_duration_sec",
            "Time node is currently in sync state",
            network.syncing_seconds,
        );
    }
    if let Some(status) = validator.consensus {
        write_gauge(text, "pbft_period", "Current PBFT period", status.period);
        write_gauge(text, "pbft_round", "Current PBFT round", status.round);
        write_gauge(text, "pbft_step", "Current PBFT step", status.step);
    }
    if let Some(votes) = validator.votes {
        write_gauge(
            text,
            "pbft_votes_count",
            "Current node votes count",
            votes.current_node_votes.unwrap_or_default(),
        );
    }
}

pub(super) fn write_legacy_pool(text: &mut String, pool: Pool) {
    write_gauge(
        text,
        "transaction_queue_transactions_count",
        "Transactions count in transactions queue",
        pool.queued,
    );
    write_gauge(
        text,
        "transaction_queue_gas_price",
        "Current gas price",
        FloatValue(pool.gas_price),
    );
}

pub(super) fn write_validator(text: &mut String, state: Validator) {
    write_collectors(text, state.collectors);
    if let Some(period) = state.finalized_period {
        write_gauge(
            text,
            "rustaxa_finalized_period",
            "Highest durable finalized PBFT period",
            period,
        );
    }
    let family = "rustaxa_finalization_advances_total";
    write_family(
        text,
        family,
        "Durable finalized head advances observed by this process",
        "counter",
    );
    writeln!(text, "{family} {}", state.finalization_advances).unwrap();
    if let Some(timestamp) = state.last_advance {
        write_gauge(
            text,
            "rustaxa_finalization_last_advance_timestamp_seconds",
            "Unix time of the last durable advance observed by this process",
            timestamp,
        );
    }
    if let Some(active) = state.sync_active {
        write_gauge(
            text,
            "rustaxa_sync_active",
            "Whether this node is in PBFT catch-up",
            u8::from(active),
        );
    }
    if let Some(target) = state.sync_target_period {
        write_gauge(
            text,
            "rustaxa_sync_target_period",
            "Finalized PBFT period advertised by a usable peer",
            target,
        );
    }
    if let Some(consensus) = state.consensus {
        write_gauge(
            text,
            "rustaxa_sync_queue_periods",
            "Processable PBFT periods in the sync queue",
            consensus.sync_queue_size,
        );
    }
    if let Some(votes) = state.votes {
        write_gauge(
            text,
            "rustaxa_validator_vote_weight_known",
            "Whether the configured validator vote weight is known",
            u8::from(votes.current_node_votes.is_some()),
        );
        if let Some(weight) = votes.total_eligible_votes {
            write_gauge(
                text,
                "rustaxa_network_eligible_vote_weight",
                "Total eligible vote weight at the finalized PBFT head",
                weight,
            );
        }
    }
    write_participation(text, &state);
    if let Some((depth, limit)) = state.packet_queue {
        write_gauge(
            text,
            "rustaxa_packet_queue_depth",
            "Packets queued in the socket scheduler",
            depth,
        );
        write_gauge(
            text,
            "rustaxa_packet_queue_limit",
            "Packet depth above which the scheduler applies queue pressure",
            limit,
        );
    }
    if let Some(dag) = state.dag {
        write_gauge(
            text,
            "rustaxa_dag_vertices",
            "Vertices in the live DAG graph",
            dag.vertex_count,
        );
        write_gauge(
            text,
            "rustaxa_dag_max_level",
            "Highest level in the live DAG graph",
            dag.max_level,
        );
        write_gauge(
            text,
            "rustaxa_dag_non_finalized_levels",
            "Non-empty non-finalized levels in the live DAG",
            dag.non_finalized_levels,
        );
    }
    if let Some(pool) = state.pool {
        write_gauge(
            text,
            "rustaxa_pool_non_finalized_transactions",
            "Transactions in the non-finalized pool",
            pool.non_finalized,
        );
        write_gauge(
            text,
            "rustaxa_pool_non_proposable_over_limit",
            "Whether non-proposable transactions exceed the pool limit",
            u8::from(pool.non_proposable_over_limit),
        );
    }
    let proposals = state.dag.map(|dag| dag.proposals).unwrap_or_default();
    write_outcomes(
        text,
        "rustaxa_dag_proposals_total",
        "Completed local DAG proposals that reached VDF start",
        "outcome",
        [
            ("accepted", proposals.accepted),
            ("rejected", proposals.rejected),
            ("cancelled", proposals.cancelled),
            ("failed", proposals.failed),
        ],
    );
    let evictions = state.pool.map(|pool| pool.evictions).unwrap_or_default();
    write_outcomes(
        text,
        "rustaxa_pool_evictions_total",
        "Pending transactions removed by pool admission or finalized nonce advancement",
        "reason",
        [
            ("overflow", evictions.overflow),
            ("stale_nonce", evictions.stale_nonce),
        ],
    );
}

fn write_participation(text: &mut String, state: &Validator) {
    let votes = state.vote_counts;
    write_outcomes(
        text,
        "rustaxa_validator_votes_total",
        "New local PBFT votes durably admitted by kind",
        "kind",
        [
            ("propose", votes.propose),
            ("soft", votes.soft),
            ("cert", votes.cert),
            ("next", votes.next),
        ],
    );
    if let Some(timestamp) = state.participation.last_vote_unix_seconds {
        write_gauge(
            text,
            "rustaxa_validator_last_vote_timestamp_seconds",
            "Unix time of the last new local PBFT vote durably admitted by this process",
            timestamp,
        );
    }
    write_counter(
        text,
        "rustaxa_validator_pbft_blocks_proposed_total",
        "New locally proposed PBFT blocks published by this process",
        state.participation.pbft_blocks_proposed,
    );
    write_outcomes(
        text,
        "rustaxa_validator_signing_failures_total",
        "Failed signing requests handled by the production signer",
        "kind",
        [
            ("digest", state.signing_failures.digest),
            ("vrf", state.signing_failures.vrf),
        ],
    );
}

fn write_collectors(text: &mut String, states: [CollectorState; Collector::COUNT]) {
    let success = "rustaxa_collector_last_success_timestamp_seconds";
    if states.iter().any(|state| state.last_success.is_some()) {
        write_family(
            text,
            success,
            "Unix time of the last successful read for each collector",
            "gauge",
        );
        for (collector, state) in Collector::ALL.into_iter().zip(states) {
            if let Some(last_success) = state.last_success {
                let label = collector.label();
                writeln!(text, "{success}{{collector=\"{label}\"}} {last_success}").unwrap();
            }
        }
    }
    let errors = "rustaxa_collector_errors_total";
    write_family(
        text,
        errors,
        "Failed read attempts for each collector",
        "counter",
    );
    for (collector, state) in Collector::ALL.into_iter().zip(states) {
        let label = collector.label();
        writeln!(text, "{errors}{{collector=\"{label}\"}} {}", state.errors).unwrap();
    }
}
