//! Reads each source independently and publishes its last good sample.

use std::time::Instant;

use rustaxa_execution::production_owner::ProductionQueryClient;
use rustaxa_execution::production_owner::socket_host::{
    NetworkMetricsStatus, ProductionNetworkHost,
};

use crate::metrics::Metrics;
use crate::metrics::validator::{Collector, Network, Pool, Validator, unix_seconds};

use super::{Update, UpdateDelay};

#[derive(Default)]
pub(super) struct Sampler {
    delays: [UpdateDelay; Collector::COUNT],
}

impl Sampler {
    pub(super) fn sample(
        &mut self,
        query: &ProductionQueryClient,
        network: &ProductionNetworkHost,
        registry: &Metrics,
    ) {
        self.collect(
            registry,
            Collector::Network,
            read_network(network),
            |state, value| state.network = Some(value),
        );
        self.collect(
            registry,
            Collector::Consensus,
            query.consensus_live_status(),
            |state, value| state.consensus = Some(value),
        );
        self.collect(
            registry,
            Collector::VoteWeight,
            query.consensus_vote_status(),
            |state, value| state.votes = Some(value),
        );
        registry.record_participation(
            query.validator_vote_counts(),
            query.validator_vote_outcomes(),
            query.validator_participation(),
            query.signing_failures(),
        );
        self.collect(
            registry,
            Collector::PbftQuorum,
            query.validator_round_status(),
            |state, round| state.pbft_round = Some(round),
        );
        self.collect(
            registry,
            Collector::Pool,
            query.transaction_pool_status(),
            |state, pool| {
                state.pool = Some(Pool {
                    queued: pool.queue_size,
                    gas_price: pool
                        .gas_price_bid
                        .iter()
                        .fold(0.0, |value, byte| value * 256.0 + f64::from(*byte)),
                    non_finalized: pool.non_finalized_size,
                    non_proposable_over_limit: pool.non_proposable_over_limit,
                    evictions: pool.evictions,
                });
            },
        );
        self.collect(
            registry,
            Collector::Dag,
            query.dag_metrics(),
            |state, value| state.dag = Some(value),
        );
        registry.record_operations(query.execution_metrics(), network.sync_metrics_snapshot());
        registry.record_connection_metrics(network.connection_metrics_snapshot());
        self.sample_network_status(registry, network.metrics_status());
    }

    pub(super) fn sample_network_status(
        &mut self,
        registry: &Metrics,
        status: NetworkMetricsStatus,
    ) {
        registry.record_sync_target(status.sync_target_period);
        self.collect(
            registry,
            Collector::Sync,
            status
                .sync_status_available
                .then_some(status.sync_active)
                .ok_or_else(|| anyhow::anyhow!("PBFT sync status is unavailable")),
            |state, active| state.sync_active = Some(active),
        );
        self.collect(
            registry,
            Collector::PacketQueue,
            status
                .packet_queue_available
                .then_some((status.packet_queue_depth, status.packet_queue_limit))
                .ok_or_else(|| anyhow::anyhow!("Packet queue status is unavailable")),
            |state, value| state.packet_queue = Some(value),
        );
    }

    pub(super) fn collect<T>(
        &mut self,
        registry: &Metrics,
        collector: Collector,
        sample: anyhow::Result<T>,
        publish: impl FnOnce(&mut Validator, T),
    ) {
        let update = if let Ok(value) = sample {
            registry.record_sample(collector, unix_seconds(), move |state| {
                publish(state, value)
            });
            Update::Published
        } else {
            registry.record_sample_error(collector);
            Update::Failed
        };
        self.delays[collector as usize].observe(collector.label(), update, Instant::now());
    }
}

fn read_network(network: &ProductionNetworkHost) -> anyhow::Result<Network> {
    Ok(Network {
        peers: network.ready_peers() as u64,
        discovered: network.nodes()?.len() as u64,
        syncing_seconds: network.sync_status()?.elapsed_ms / 1000,
    })
}
