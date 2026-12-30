//! Turn measured download samples into honest, readable progress.

use super::models::DownloadProgress;
use super::text::{format_bytes, format_duration};

/// Text and bar position for one moment of a download.
#[derive(Clone, Debug, PartialEq)]
pub struct ProgressView {
    pub fraction: Option<f64>,
    pub speed: String,
    pub remaining: String,
    pub downloaded: String,
}

/// Smooths the figures and never lets the bar move backwards.
#[derive(Debug, Default)]
pub struct ProgressPresenter {
    total: Option<u64>,
    total_invalid: bool,
    speed: Option<(f64, f64)>,
    eta: Option<(f64, f64)>,
    last_bytes: u64,
    last_fraction: f64,
}

/// Share of the distance to a new sample covered after `elapsed` seconds.
fn weight(elapsed: f64) -> f64 {
    const HALF_LIFE: f64 = 6.0;
    1.0 - (-std::f64::consts::LN_2 * elapsed.max(0.0) / HALF_LIFE).exp()
}

impl ProgressPresenter {
    /// Digest one sample taken at `now`, in seconds of any steady clock.
    pub fn update(&mut self, progress: &DownloadProgress, now: f64) -> ProgressView {
        let downloaded = progress.downloaded_bytes;
        self.track_total(downloaded, progress.total_bytes.filter(|total| *total > 0));

        let raw_speed = progress.bytes_per_second.filter(|speed| *speed > 0.0);
        if let Some(raw) = raw_speed {
            let smooth = self.speed.map_or(raw, |(old, at)| old + weight(now - at) * (raw - old));
            self.speed = Some((smooth, now));
        }
        let source_eta = progress.eta_seconds.filter(|eta| *eta >= 0.0);
        if let Some(eta) = source_eta {
            let smooth = self.eta.map_or(eta, |(old, at)| {
                let predicted = (old - (now - at).max(0.0)).max(0.0);
                predicted + weight(now - at) * (eta - predicted)
            });
            self.eta = Some((smooth, now));
        }

        let speed = raw_speed.map_or("—".into(), |speed| format!("{}/s", format_bytes(Some(speed))));
        let bytes = format_bytes(Some(downloaded as f64));
        let Some(total) = self.total else {
            let remaining = match (source_eta, self.eta) {
                (Some(_), Some((eta, _))) => format!("≈{}", format_duration(Some(eta.ceil()))),
                _ => "—".into(),
            };
            // Finished fragments are exact even though their byte total is not.
            let fraction = progress.completed_fraction.map(|fraction| {
                self.last_fraction = self.last_fraction.max(fraction.clamp(0.0, 0.99));
                self.last_fraction
            });
            return ProgressView { fraction, speed, remaining, downloaded: bytes };
        };
        let left = total.saturating_sub(downloaded) as f64;
        let remaining = match self.speed {
            Some((speed, _)) if left > 0.0 => format_duration(Some((left / speed).ceil())),
            _ => "—".into(),
        };
        ProgressView {
            fraction: Some((downloaded as f64 / total as f64).min(0.99)),
            speed, remaining, downloaded: format!("{bytes} of {}", format_bytes(Some(total as f64))),
        }
    }

    /// Contradictory totals mean the source gave no reliable size.
    fn track_total(&mut self, downloaded: u64, reported: Option<u64>) {
        if downloaded < self.last_bytes {
            self.total_invalid = true;
            self.speed = None;
        }
        self.last_bytes = downloaded;
        if let (Some(known), Some(reported)) = (self.total, reported) {
            self.total_invalid |= known != reported;
        }
        self.total = if self.total_invalid { None } else { self.total.or(reported) };
        if self.total.is_some_and(|total| downloaded > total) {
            self.total_invalid = true;
            self.total = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::models::ProgressState;

    fn sample(bytes: u64, total: Option<u64>, fraction: Option<f64>) -> DownloadProgress {
        DownloadProgress {
            downloaded_bytes: bytes, total_bytes: total, bytes_per_second: Some(1024.0),
            eta_seconds: Some(20.0), completed_fraction: fraction,
            ..DownloadProgress::phase(ProgressState::Downloading, "")
        }
    }

    #[test]
    fn exact_size_shows_what_is_left() {
        let view = ProgressPresenter::default().update(&sample(1024, Some(4096), None), 0.0);
        assert_eq!(view.fraction, Some(0.25));
        assert_eq!((view.speed.as_str(), view.remaining.as_str()), ("1.0 KB/s", "00:03"));
        assert_eq!(view.downloaded, "1.0 KB of 4.0 KB");
    }

    #[test]
    fn bar_never_moves_back_and_never_claims_completion() {
        let mut presenter = ProgressPresenter::default();
        let shown: Vec<_> = [0.4, 0.3, 0.5, 1.0].iter().enumerate()
            .map(|(i, f)| presenter.update(&sample(i as u64, None, Some(*f)), i as f64).fraction.unwrap())
            .collect();
        assert_eq!(shown, [0.4, 0.4, 0.5, 0.99]);
    }

    #[test]
    fn contradictory_totals_are_dropped() {
        let mut presenter = ProgressPresenter::default();
        presenter.update(&sample(10, Some(100), None), 0.0);
        assert_eq!(presenter.update(&sample(20, Some(200), None), 1.0).fraction, None);
        assert_eq!(presenter.update(&sample(30, Some(200), None), 2.0).fraction, None);
    }
}
