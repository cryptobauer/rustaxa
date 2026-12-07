//! Checks benchmark completion and transaction order.

use std::{
    sync::atomic::{AtomicU64, Ordering::Relaxed},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Result, ensure};

pub(super) fn claim_slot(
    claimed: &AtomicU64,
    limit: u64,
    completed: impl Fn() -> u64,
    stall_timeout: Duration,
) -> Result<()> {
    let mut last_progress = None;
    for attempt in 0_u64.. {
        let current = completed();
        if claimed
            .try_update(Relaxed, Relaxed, |count| {
                (count.saturating_sub(current) < limit).then_some(count + 1)
            })
            .is_ok()
        {
            return Ok(());
        }
        if attempt % 64 == 0 {
            let now = Instant::now();
            let (last_completed, progress_at) = last_progress.get_or_insert((current, now));
            if current > *last_completed {
                (*last_completed, *progress_at) = (current, now);
            }
            ensure!(
                now.duration_since(*progress_at) < stall_timeout,
                "Packet scheduler stalled at {current} completions while a producer waited for capacity"
            );
        }
        thread::yield_now();
    }
    unreachable!("the producer retries until it claims capacity or detects a stall")
}

pub(super) fn check_terminal_counts(
    kind: u8,
    queued: u64,
    accepted: u64,
    duplicates: u64,
    terminal: u64,
    expected_accepted: u64,
    expected_duplicates: u64,
) -> Result<()> {
    ensure!(
        queued == terminal && accepted == expected_accepted && duplicates == expected_duplicates,
        "Packet kind {kind} terminal outcomes differ: queued {queued}, terminal {terminal}, accepted {accepted}/{expected_accepted}, duplicate {duplicates}/{expected_duplicates}"
    );
    Ok(())
}

pub(super) fn check_nonce_order(previous: &mut Option<u64>, nonce: u64) -> Result<()> {
    ensure!(
        previous.is_none_or(|previous| previous < nonce),
        "Transaction gossip members are out of nonce order"
    );
    *previous = Some(nonce);
    Ok(())
}

pub(super) fn check_member_counts(
    outcomes: (u64, u64, u64),
    observed_new: u64,
    queued: u64,
    stale: u64,
    overload: bool,
) -> Result<()> {
    let (new, known, other) = outcomes;
    ensure!(
        new == observed_new && new + known + other + stale == queued && (overload || other == 0),
        "Transaction member outcomes differ from queued members and observations: {outcomes:?}"
    );
    Ok(())
}
