//! Measure a running download.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::domain::{DownloadProgress, ProgressState};

const SAMPLE: Duration = Duration::from_millis(200);
/// Speed is averaged over this many samples (3 seconds).
const WINDOW: usize = 15;

/// Counters shared by every connection.
pub struct Meter {
    weights: Vec<f64>,
    bytes: AtomicU64,
    track: AtomicUsize,
    done: AtomicU64,
    goal: AtomicU64,
    total: Mutex<Option<u64>>,
}

impl Meter {
    pub fn new(weights: Vec<f64>) -> Self {
        let usable = weights.iter().all(|weight| *weight > 0.0);
        let weights = if usable { weights } else { vec![1.0; weights.len()] };
        Self {
            weights, bytes: AtomicU64::new(0), track: AtomicUsize::new(0), done: AtomicU64::new(0),
            goal: AtomicU64::new(0), total: Mutex::default(),
        }
    }

    /// Declare the exact size of every track, when all of them are known.
    pub fn expect_bytes(&self, sizes: Option<Vec<u64>>) {
        *self.total.lock().unwrap_or_else(PoisonError::into_inner) = sizes.map(|sizes| sizes.iter().sum());
    }

    pub(super) fn begin(&self, track: usize) {
        self.track.store(track, Relaxed);
        self.done.store(0, Relaxed);
        self.goal.store(0, Relaxed);
    }

    /// Start the current track over.
    pub(super) fn begin_again(&self) {
        self.done.store(0, Relaxed);
    }

    /// Set how many units (bytes or pieces) complete the current track.
    pub(super) fn set_goal(&self, goal: u64) {
        self.goal.store(goal, Relaxed);
    }

    pub(super) fn add_bytes(&self, bytes: usize) {
        self.bytes.fetch_add(bytes as u64, Relaxed);
    }

    /// Discard bytes that will be requested again.
    pub(super) fn take_back(&self, bytes: u64) {
        self.bytes.fetch_sub(bytes, Relaxed);
    }

    pub(super) fn finish_units(&self, units: u64) {
        self.done.fetch_add(units, Relaxed);
    }

    fn fraction(&self) -> Option<f64> {
        let goal = self.goal.load(Relaxed);
        if goal == 0 {
            return None;
        }
        let part = (self.done.load(Relaxed) as f64 / goal as f64).min(1.0);
        let track = self.track.load(Relaxed);
        let before: f64 = self.weights[..track].iter().sum();
        Some((before + self.weights[track] * part) / self.weights.iter().sum::<f64>())
    }

    /// Report five times per second until dropped.
    pub(super) async fn publish(&self, report: &(dyn Fn(DownloadProgress) + Send + Sync)) {
        let started = Instant::now();
        let mut samples = VecDeque::from([(started, 0u64)]);
        let mut timer = tokio::time::interval(SAMPLE);
        loop {
            timer.tick().await;
            let (now, bytes) = (Instant::now(), self.bytes.load(Relaxed));
            let fraction = self.fraction();
            if fraction.is_none() && bytes == 0 {
                continue; // Still opening the source.
            }
            samples.push_back((now, bytes));
            if samples.len() > WINDOW + 1 {
                samples.pop_front();
            }
            let (since, before) = samples[0];
            let elapsed = now.duration_since(since).as_secs_f64();
            let speed = (elapsed > 0.0).then(|| bytes.saturating_sub(before) as f64 / elapsed);
            let spent = started.elapsed().as_secs_f64();
            // Before a few percent the estimate would only be noise.
            let eta = fraction.filter(|part| *part >= 0.02 && spent >= 1.0).map(|part| spent / part * (1.0 - part));
            report(DownloadProgress {
                state: ProgressState::Downloading, message: "Downloading", downloaded_bytes: bytes,
                total_bytes: *self.total.lock().unwrap_or_else(PoisonError::into_inner),
                bytes_per_second: speed, eta_seconds: eta, completed_fraction: fraction,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separate_streams_share_one_bar() {
        let meter = Meter::new(vec![9.0, 1.0]);
        assert_eq!(meter.fraction(), None);
        meter.set_goal(10);
        meter.finish_units(5);
        assert_eq!(meter.fraction(), Some(0.45));
        meter.begin(1);
        meter.set_goal(4);
        meter.finish_units(2);
        assert_eq!(meter.fraction(), Some(0.95));
    }
}
