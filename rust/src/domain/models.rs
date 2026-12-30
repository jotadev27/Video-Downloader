//! What the application knows about a video and a download.

use std::path::PathBuf;

use super::text::format_bytes;

/// Clips up to this length are probably previews of a longer video.
pub const PREVIEW_SECONDS: f64 = 90.0;

/// One resolution offered by the source. Height 0 means "whatever it has".
#[derive(Clone, Debug, PartialEq)]
pub struct VideoQuality {
    pub height: u32,
    pub estimated_bytes: Option<u64>,
    pub fps: Option<f64>,
}

impl VideoQuality {
    pub fn unknown(height: u32, estimated_bytes: Option<u64>) -> Self {
        Self { height, estimated_bytes, fps: None }
    }

    /// ```
    /// use video_downloader::domain::VideoQuality;
    /// let quality = VideoQuality { height: 1080, estimated_bytes: Some(2 << 20), fps: Some(29.97) };
    /// assert_eq!(quality.label(), "1080p · 30 fps · approx. 2.0 MB");
    /// ```
    pub fn label(&self) -> String {
        if self.height == 0 {
            return "Source quality".into();
        }
        let mut label = format!("{}p", self.height);
        if let Some(fps) = self.fps.filter(|fps| *fps > 0.0) {
            label += &format!(" · {} fps", fps.round_ties_even());
        }
        if let Some(bytes) = self.estimated_bytes.filter(|bytes| *bytes > 0) {
            label += &format!(" · approx. {}", format_bytes(Some(bytes as f64)));
        }
        label
    }
}

/// The result of inspecting a link. `qualities` is sorted from best to smallest.
#[derive(Clone, Debug, PartialEq)]
pub struct VideoInfo {
    pub title: String,
    pub webpage_url: String,
    pub duration_seconds: Option<u64>,
    pub uploader: Option<String>,
    pub qualities: Vec<VideoQuality>,
    /// Cover images, tried in order.
    pub covers: Vec<String>,
    pub likely_preview: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgressState {
    Preparing,
    Downloading,
    Processing,
    Validating,
}

/// One measurement of a running download.
#[derive(Clone, Debug, PartialEq)]
pub struct DownloadProgress {
    pub state: ProgressState,
    pub message: &'static str,
    pub downloaded_bytes: u64,
    /// Present only when the source declared an exact size.
    pub total_bytes: Option<u64>,
    pub bytes_per_second: Option<f64>,
    pub eta_seconds: Option<f64>,
    /// Share of the media already fetched, when the size is only estimated.
    pub completed_fraction: Option<f64>,
}

impl DownloadProgress {
    pub fn phase(state: ProgressState, message: &'static str) -> Self {
        Self {
            state, message, downloaded_bytes: 0, total_bytes: None, bytes_per_second: None,
            eta_seconds: None, completed_fraction: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadResult {
    pub file_path: PathBuf,
    pub actual_height: u32,
    pub requested_height: u32,
}

impl DownloadResult {
    pub fn quality_matches(&self) -> bool {
        self.requested_height == 0 || self.actual_height == self.requested_height
    }
}
