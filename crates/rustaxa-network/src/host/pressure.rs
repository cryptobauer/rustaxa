//! Applies configured sustained queue pressure and peer processing limits.

use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

/// Receipt limits for a validator's packet scheduler.
#[derive(Clone, Default)]
pub struct PressureConfig {
    /// Queue size above which overload handling starts. Zero disables it.
    pub queue_limit: usize,
    /// Queue size above which the per-peer processing limit applies.
    pub peer_queue_limit: usize,
    /// Total processing time allowed per peer in one window.
    pub peer_time_limit: Duration,
    /// Period over which the scheduler adds processing time.
    pub peer_time_window: Duration,
    /// Time the queue may stay over its limit before disconnecting peers.
    pub queue_limit_time: Duration,
    /// Minimum time between overload disconnects.
    pub disconnect_interval: Duration,
}

#[derive(Default)]
struct Lane {
    ready: usize,
    overloaded_since: Option<Instant>,
    last_disconnect: Option<Instant>,
    ready_at_disconnect: usize,
}

pub(super) struct Pressure {
    pub(super) config: PressureConfig,
    lanes: Mutex<[Lane; 2]>,
}

impl Pressure {
    pub(super) fn new(config: PressureConfig) -> Self {
        Self {
            config,
            lanes: Default::default(),
        }
    }

    pub(super) fn set_ready(&self, counts: [usize; 2]) {
        for (lane, count) in self
            .lanes
            .lock()
            .expect("pressure lock")
            .iter_mut()
            .zip(counts)
        {
            lane.ready = count;
        }
    }

    pub(super) fn may_open(&self, lane: u32, queued: usize) -> bool {
        if self.config.queue_limit == 0 || queued <= self.config.queue_limit {
            return true;
        }
        let lanes = self.lanes.lock().expect("pressure lock");
        let lane = &lanes[usize::from(lane == 6)];
        lane.overloaded_since.is_none() || lane.ready < lane.ready_at_disconnect
    }

    pub(super) fn reject(&self, lane: u32, queued: usize, processing: &Processing) -> bool {
        let now = Instant::now();
        if self.config.peer_queue_limit != 0
            && queued > self.config.peer_queue_limit
            && processing.over_limit(&self.config, now)
        {
            return true;
        }
        if self.config.queue_limit == 0 {
            return false;
        }
        let mut lanes = self.lanes.lock().expect("pressure lock");
        let lane = &mut lanes[usize::from(lane == 6)];
        if queued <= self.config.queue_limit {
            lane.overloaded_since = None;
            lane.ready_at_disconnect = 0;
            return false;
        }
        let since = *lane.overloaded_since.get_or_insert(now);
        let due = now.duration_since(since) > self.config.queue_limit_time
            && lane
                .last_disconnect
                .is_none_or(|last| now.duration_since(last) > self.config.disconnect_interval);
        if due {
            lane.last_disconnect = Some(now);
            lane.ready_at_disconnect = lane.ready;
        }
        due && lane.ready_at_disconnect > 5
    }
}

#[derive(Default)]
pub(super) struct Processing(Mutex<Option<(Instant, Duration)>>);

impl Processing {
    pub(super) fn record(&self, elapsed: Duration, window: Duration) {
        let now = Instant::now();
        let mut window_total = self.0.lock().expect("peer processing lock");
        let total = window_total.get_or_insert((now, Duration::ZERO));
        if now.duration_since(total.0) > window {
            *total = (now, elapsed);
        } else {
            total.1 = total.1.saturating_add(elapsed);
        }
    }

    fn over_limit(&self, config: &PressureConfig, now: Instant) -> bool {
        self.0
            .lock()
            .expect("peer processing lock")
            .is_some_and(|(start, elapsed)| {
                now.duration_since(start) <= config.peer_time_window
                    && elapsed > config.peer_time_limit
            })
    }
}
