use super::*;
use crate::test_events::capture;
use tracing::Level;

#[test]
fn observation_stall_reports_once_and_retries_the_same_head_first() {
    let observations = Observations::default();
    observations.push(Commit::Finalized {
        number: 42,
        hash: [1; 32],
    });
    let start = Instant::now();
    let mut delivered = Vec::new();
    let logs = capture(|| {
        observations.drain(
            |event| {
                assert_eq!(event.period(), Some(42));
                observations.push(Commit::Transaction([2; 32]));
                anyhow::bail!("Read unavailable");
            },
            || start,
        );
        for seconds in [1, 5, 6] {
            observations.drain(
                |event| {
                    assert_eq!(event.period(), Some(42));
                    anyhow::bail!("Read unavailable");
                },
                || start + Duration::from_secs(seconds),
            );
        }
        observations.drain(
            |event| {
                match event {
                    Commit::Finalized { hash, .. } | Commit::Transaction(hash) => {
                        delivered.push(*hash);
                    }
                    _ => panic!("Unexpected observation"),
                }
                Ok(())
            },
            || start + Duration::from_secs(7),
        );
        observations.drain(|_| panic!("Observation was delivered twice"), Instant::now);
    });

    assert_eq!(delivered, [[1; 32], [2; 32]]);
    assert_eq!(logs.len(), 2);
    for log in &logs {
        assert_eq!(log.target, "rustaxa::rpc");
        assert_eq!(log.fields["observation_kind"], "finalized_block");
        assert_eq!(log.fields["period"], 42);
    }
    assert_eq!(logs[0].level, Level::WARN);
    assert_eq!(logs[0].fields["event"], "observation_delivery_stalled");
    assert_eq!(logs[0].fields["pending_count"], 2);
    assert_eq!(logs[0].fields["elapsed_ms"], 5_000);
    assert_eq!(logs[1].level, Level::INFO);
    assert_eq!(logs[1].fields["event"], "observation_delivery_resumed");
    assert_eq!(logs[1].fields["pending_count"], 1);
    assert_eq!(logs[1].fields["elapsed_ms"], 7_000);
}

#[test]
fn transient_observation_error_does_not_log_or_start_a_later_stall() {
    let observations = Observations::default();
    let start = Instant::now();
    let fail = |_: &Commit| anyhow::bail!("Read unavailable");
    let logs = capture(|| {
        for seconds in [0, 10] {
            observations.push(Commit::Dag {
                bytes: Vec::new(),
                hash: [1; 32],
            });
            let now = start + Duration::from_secs(seconds);
            observations.drain(fail, || now);
            observations.drain(|_| Ok(()), || now + Duration::from_secs(1));
        }
    });
    assert!(logs.is_empty());
}

#[test]
fn observation_metrics_include_in_flight_and_retained_items() {
    let metrics = Arc::new(Metrics::default());
    let observations = Observations {
        metrics: Some(Arc::clone(&metrics)),
        ..Observations::default()
    };
    let pending = "rustaxa_rpc_observation_pending";
    let age = "rustaxa_rpc_observation_oldest_age_seconds";
    let retries = "rustaxa_rpc_observation_delivery_retries_total";
    let check = |metric: &str, value| {
        let sample = format!("{metric} {value}");
        assert!(
            metrics.scrape().lines().any(|line| line == sample),
            "{sample}"
        );
    };
    observations.push(Commit::Transaction([1; 32]));
    {
        let mut state = observations.pending.lock().unwrap();
        state.queue[0].queued_at = Some(Instant::now() - Duration::from_secs(10));
        state.update_metrics(metrics.delivery());
    }
    let check_oldest = || {
        let scrape = metrics.scrape();
        let value: f64 = scrape
            .lines()
            .find_map(|line| line.strip_prefix(age)?.strip_prefix(' '))
            .unwrap()
            .parse()
            .unwrap();
        assert!(value >= 10.0);
    };
    observations.drain(
        |_| {
            check(pending, 1);
            check_oldest();
            observations.push(Commit::Transaction([2; 32]));
            check(pending, 2);
            anyhow::bail!("Read unavailable");
        },
        Instant::now,
    );
    check(pending, 2);
    check(retries, 0);
    check_oldest();
    observations.drain(
        |event| {
            check(retries, 1);
            match event {
                Commit::Transaction(hash) if *hash == [1; 32] => {
                    check(pending, 2);
                    check_oldest();
                }
                Commit::Transaction(hash) if *hash == [2; 32] => check(pending, 1),
                _ => panic!("Unexpected observation"),
            }
            Ok(())
        },
        Instant::now,
    );
    check(pending, 0);
    check(age, 0);
    check(retries, 1);
}
