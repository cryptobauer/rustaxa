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
