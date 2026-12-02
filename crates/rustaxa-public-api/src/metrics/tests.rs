use super::*;

#[test]
fn first_scrape_matches_baseline_without_rpc() {
    let metrics = Metrics::default();
    metrics.record_sample(Collector::Network, 1.0, |state| {
        state.network = Some(validator::Network {
            peers: 0,
            discovered: 0,
            syncing_seconds: 0,
        });
        state.consensus = Some(rustaxa_consensus::ConsensusLiveStatus {
            period: 5,
            round: 1,
            step: 1,
            finalized_chain_size: 4,
            syncing_period: 4,
            sync_queue_size: 0,
        });
        state.votes = Some(rustaxa_consensus::ConsensusVoteStatus {
            current_node_votes: None,
            total_eligible_votes: None,
        });
        state.pool = Some(validator::Pool {
            queued: 0,
            gas_price: 1_000_000_000.0,
            non_finalized: 0,
            non_proposable_over_limit: false,
            evictions: Default::default(),
        });
    });

    assert_eq!(
        metrics.scrape().split("# HELP rustaxa_").next().unwrap(),
        r#"# HELP exposer_transferred_bytes_total Transferred bytes to metrics services
# TYPE exposer_transferred_bytes_total counter
exposer_transferred_bytes_total 0
# HELP exposer_scrapes_total Number of times metrics were scraped
# TYPE exposer_scrapes_total counter
exposer_scrapes_total 0
# HELP exposer_request_latencies Latencies of serving scrape requests, in microseconds
# TYPE exposer_request_latencies summary
exposer_request_latencies_count 0
exposer_request_latencies_sum 0
exposer_request_latencies{quantile="0.5"} Nan
exposer_request_latencies{quantile="0.9"} Nan
exposer_request_latencies{quantile="0.99"} Nan
# HELP network_peers_count Count of peers that node is connected to
# TYPE network_peers_count gauge
network_peers_count 0
# HELP network_discovered_peers_count Count of discovered peers
# TYPE network_discovered_peers_count gauge
network_discovered_peers_count 0
# HELP network_syncing_duration_sec Time node is currently in sync state
# TYPE network_syncing_duration_sec gauge
network_syncing_duration_sec 0
# HELP pbft_period Current PBFT period
# TYPE pbft_period gauge
pbft_period 5
# HELP pbft_round Current PBFT round
# TYPE pbft_round gauge
pbft_round 1
# HELP pbft_step Current PBFT step
# TYPE pbft_step gauge
pbft_step 1
# HELP pbft_votes_count Current node votes count
# TYPE pbft_votes_count gauge
pbft_votes_count 0
# HELP transaction_queue_transactions_count Transactions count in transactions queue
# TYPE transaction_queue_transactions_count gauge
transaction_queue_transactions_count 0
# HELP transaction_queue_gas_price Current gas price
# TYPE transaction_queue_gas_price gauge
transaction_queue_gas_price 1000000000
"#
    );
}

#[test]
fn finalized_block_gauges_change_together() {
    let metrics = Metrics::default();
    assert!(!metrics.scrape().contains("pbft_block_"));
    metrics.record_finalized_block(FinalizedBlock {
        number: 5,
        transactions_count: 11,
        timestamp: 123,
    });
    let first = metrics.scrape();
    assert!(first.contains("pbft_block_number 5\n"));
    assert!(first.contains("pbft_block_transactions_count 11\n"));
    assert!(first.contains("pbft_block_timestamp 123\n"));
    metrics.record_finalized_block(FinalizedBlock {
        number: 6,
        transactions_count: 0,
        timestamp: 124,
    });
    let second = metrics.scrape();
    assert!(second.contains("pbft_block_number 6\n"));
    assert!(second.contains("pbft_block_transactions_count 0\n"));
    assert!(second.contains("pbft_block_timestamp 124\n"));
}

#[test]
fn request_histogram_has_inclusive_cumulative_buckets() {
    let metrics = Metrics::default();
    let ip = "192.0.2.10";
    let request = br#"{"method":"eth_blockNumber"}"#;
    for micros in [1_000, 1_001, 10_000_001] {
        metrics.observe_request(request, ip, Connection::Http, Duration::from_micros(micros));
    }
    metrics.observe_request(
        request,
        ip,
        Connection::WebSocket,
        Duration::from_nanos(999),
    );
    let histogram = metrics.scrape();
    assert!(histogram.contains(
        r#"# HELP jsonrpc_request_duration RPC request duration
# TYPE jsonrpc_request_duration histogram
jsonrpc_request_duration_count{connection="HTTP",ip="192.0.2.10",method="eth_blockNumber"} 3
jsonrpc_request_duration_sum{connection="HTTP",ip="192.0.2.10",method="eth_blockNumber"} 10002002
jsonrpc_request_duration_bucket{connection="HTTP",ip="192.0.2.10",method="eth_blockNumber",le="1000"} 1
jsonrpc_request_duration_bucket{connection="HTTP",ip="192.0.2.10",method="eth_blockNumber",le="10000"} 2
jsonrpc_request_duration_bucket{connection="HTTP",ip="192.0.2.10",method="eth_blockNumber",le="100000"} 2
jsonrpc_request_duration_bucket{connection="HTTP",ip="192.0.2.10",method="eth_blockNumber",le="1000000"} 2
jsonrpc_request_duration_bucket{connection="HTTP",ip="192.0.2.10",method="eth_blockNumber",le="10000000"} 2
jsonrpc_request_duration_bucket{connection="HTTP",ip="192.0.2.10",method="eth_blockNumber",le="+Inf"} 3
jsonrpc_request_duration_count{connection="WebSocket",ip="192.0.2.10",method="eth_blockNumber"} 1
jsonrpc_request_duration_sum{connection="WebSocket",ip="192.0.2.10",method="eth_blockNumber"} 0
"#
    ));
}

#[test]
fn method_labels_match_the_legacy_scan() {
    let metrics = Metrics::default();
    metrics.observe_request(
        br#"{"method" :"ignored"}"#,
        "ignored",
        Connection::Http,
        Duration::ZERO,
    );
    assert!(!metrics.scrape().contains("jsonrpc_request_duration"));
    metrics.observe_request(
        br#"[{"method": "repeated"},{"method":"repeated"},{"method":"escaped\nname"},{"method":"incomplete"#,
        "first\n\"second\\third",
        Connection::Http,
        Duration::from_micros(123),
    );
    let text = metrics.scrape();
    assert!(text.contains(
        r#"jsonrpc_request_duration_count{connection="HTTP",ip="first\n\"second\\third",method="repeated"} 2"#
    ));
    assert!(text.contains(
        r#"jsonrpc_request_duration_sum{connection="HTTP",ip="first\n\"second\\third",method="escaped\\nname"} 123"#
    ));
    assert!(!text.contains("incomplete"));
}

#[test]
fn self_metrics_report_completed_scrapes_and_keep_cumulative_totals() {
    let metrics = Metrics::default();
    let first = metrics.scrape();
    assert!(first.contains("exposer_scrapes_total 0\n"));
    assert!(first.contains("exposer_request_latencies{quantile=\"0.99\"} Nan\n"));
    metrics.record_scrape(99, Duration::from_micros(42));
    let second = metrics.scrape();
    assert!(second.contains("exposer_transferred_bytes_total 99\n"));
    assert!(second.contains("exposer_scrapes_total 1\n"));
    assert!(second.contains("exposer_request_latencies_sum 42\n"));
    assert!(second.contains("exposer_request_latencies{quantile=\"0.99\"} 42\n"));
}

#[test]
fn old_latencies_expire_while_totals_remain() {
    let start = Instant::now();
    let mut scrapes = Scrapes::new(start);
    scrapes.record(100, Duration::from_micros(5), start);
    scrapes.record(
        200,
        Duration::from_micros(42),
        start + Duration::from_secs(13),
    );
    let mut text = String::new();
    scrapes.write(&mut text, start + Duration::from_secs(60));
    assert!(text.contains("exposer_scrapes_total 2\n"));
    assert!(text.contains("exposer_transferred_bytes_total 300\n"));
    assert!(text.contains("exposer_request_latencies_sum 47\n"));
    assert!(text.contains("exposer_request_latencies{quantile=\"0.5\"} 42\n"));
    text.clear();
    scrapes.write(&mut text, start + Duration::from_secs(72));
    assert!(text.contains("exposer_request_latencies{quantile=\"0.5\"} Nan\n"));
}

#[test]
fn excess_rpc_labels_share_one_histogram_per_transport() {
    let metrics = Metrics::default();
    let observe = |method: &str, ip, connection, micros| {
        let request = format!(r#"{{"method":"{method}"}}"#);
        metrics.observe_request(
            request.as_bytes(),
            ip,
            connection,
            Duration::from_micros(micros),
        );
    };
    for i in 0..4096 {
        observe(&format!("m{i}"), "192.0.2.1", Connection::Http, 1);
    }
    observe("m0", "192.0.2.1", Connection::Http, 4);
    observe("new", "192.0.2.2", Connection::Http, 1_000);
    observe("new", "192.0.2.2", Connection::Http, 1_001);
    observe("m0", "192.0.2.1", Connection::WebSocket, 10);
    let text = metrics.scrape();
    assert_eq!(
        text.lines()
            .filter(|line| line.starts_with("jsonrpc_request_duration_count{"))
            .count(),
        4098
    );
    assert!(text.contains(r#"ip="192.0.2.1",method="m0"} 2"#));
    assert!(!text.contains("192.0.2.2"));
    for line in [
        r#"jsonrpc_request_duration_count{connection="HTTP",overflow="true"} 2"#,
        r#"jsonrpc_request_duration_sum{connection="HTTP",overflow="true"} 2001"#,
        r#"jsonrpc_request_duration_bucket{connection="HTTP",overflow="true",le="1000"} 1"#,
        r#"jsonrpc_request_duration_count{connection="WebSocket",overflow="true"} 1"#,
    ] {
        assert!(text.lines().any(|sample| sample == line), "{line}");
    }
}
