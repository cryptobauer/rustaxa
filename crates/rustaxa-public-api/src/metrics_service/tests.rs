use super::*;
use crate::test_events::capture;
use tracing::Level;

#[test]
fn delayed_metrics_recover_when_their_own_values_are_published() {
    let registry = Metrics::default();
    let old_sample = StatusSample {
        pbft_period: 10,
        ..StatusSample::default()
    };
    let old_block = FinalizedBlock {
        number: 9,
        transactions_count: 0,
        timestamp: 5,
    };
    registry.update_status(old_sample);
    registry.record_finalized_block(old_block);
    let old_metrics = registry.scrape();
    let pending = Mutex::new(Some((10, [10; 32])));
    let now = Instant::now();
    let mut sample_delay = UpdateDelay::default();
    let mut finalization_delay = UpdateDelay::default();

    let logs = capture(|| {
        for seconds in [0, 1, 5, 6] {
            let now = now + Duration::from_secs(seconds);
            let update = update_status(&registry, Err(anyhow::anyhow!("Sample unavailable")));
            sample_delay.observe("status_sample", update, now);
            let update = update_finalization(&registry, &pending, |number, hash| {
                assert_eq!((number, hash), (10, [10; 32]));
                anyhow::bail!("Block read unavailable");
            });
            assert!(update == Update::Failed);
            finalization_delay.observe("finalization", update, now);
            assert_eq!(registry.scrape(), old_metrics);
        }

        let update = update_finalization(&registry, &pending, |_, _| Ok(None));
        assert!(update == Update::Unchanged);
        finalization_delay.observe("finalization", update, now + Duration::from_secs(7));
        assert_eq!(*pending.lock().unwrap(), None);
        assert_eq!(registry.scrape(), old_metrics);

        let update = update_status(
            &registry,
            Ok(StatusSample {
                pbft_period: 11,
                ..old_sample
            }),
        );
        sample_delay.observe("status_sample", update, now + Duration::from_secs(8));
        let metrics = registry.scrape();
        assert!(metrics.contains("\npbft_period 11\n"));
        assert!(metrics.contains("\npbft_block_number 9\n"));

        *pending.lock().unwrap() = Some((11, [11; 32]));
        let update = update_finalization(&registry, &pending, |number, _| {
            Ok(Some(FinalizedBlock {
                number,
                ..old_block
            }))
        });
        finalization_delay.observe("finalization", update, now + Duration::from_secs(9));
        assert_eq!(*pending.lock().unwrap(), None);
        assert!(registry.scrape().contains("\npbft_block_number 11\n"));
    });

    assert_eq!(logs.len(), 4);
    for (log, (level, event, operation, elapsed_ms)) in logs.iter().zip([
        (
            Level::WARN,
            "metrics_update_delayed",
            "status_sample",
            5_000,
        ),
        (Level::WARN, "metrics_update_delayed", "finalization", 5_000),
        (
            Level::INFO,
            "metrics_update_resumed",
            "status_sample",
            8_000,
        ),
        (Level::INFO, "metrics_update_resumed", "finalization", 9_000),
    ]) {
        assert_eq!(log.target, "rustaxa::metrics");
        assert_eq!(log.level, level);
        assert_eq!(log.fields["event"], event);
        assert_eq!(log.fields["operation"], operation);
        assert_eq!(log.fields["elapsed_ms"], elapsed_ms);
    }
}
