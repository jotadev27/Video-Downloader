//! Fetch media over several reused connections and join it into one file.

mod meter;
pub mod mux;
mod ranges;
mod segments;

use std::path::{Path, PathBuf};

use tokio_util::sync::CancellationToken;

pub use meter::Meter;
pub use ranges::split_ranges;

use crate::domain::{AppError, DownloadProgress, ErrorCode};
use crate::media::hls::{self, Segment};
use crate::net::{Failure, Headers, WebClient};

/// Where the bytes of one stream come from.
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// One file. `gentle` servers slow down large or numerous requests.
    File { url: String, gentle: bool },
    /// An HLS media playlist.
    Playlist { url: String },
    /// Pieces listed by a DASH manifest.
    Pieces(Vec<Segment>),
}

/// One stream of the chosen quality: video, audio, or both together.
#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub source: Source,
    pub headers: Headers,
    /// Expected size relative to the other tracks.
    pub weight: f64,
}

/// A stream stored on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredTrack {
    pub path: PathBuf,
    /// Joined pieces need a new index before players can seek in them.
    pub needs_remux: bool,
}

/// Download every track into `folder`.
///
/// # Errors
/// Returns the first failure. A partial file is never reported as complete.
pub async fn fetch_tracks(
    client: &WebClient, tracks: &[Track], folder: &Path, cancel: &CancellationToken,
    report: &(dyn Fn(DownloadProgress) + Send + Sync),
) -> Result<Vec<StoredTrack>, Failure> {
    let meter = Meter::new(tracks.iter().map(|track| track.weight).collect());
    let work = async {
        let mut sizes = Vec::with_capacity(tracks.len());
        for track in tracks {
            sizes.push(match &track.source {
                Source::File { url, .. } => ranges::exact_size(client, url, &track.headers).await?,
                _ => None,
            });
        }
        meter.expect_bytes(sizes.iter().copied().collect::<Option<Vec<_>>>());
        let mut stored = Vec::with_capacity(tracks.len());
        for (index, (track, size)) in tracks.iter().zip(sizes).enumerate() {
            let path = folder.join(format!("track-{index}.part"));
            meter.begin(index);
            let needs_remux = match &track.source {
                Source::File { url, gentle } => {
                    ranges::fetch(client, url, &track.headers, size, *gentle, &path, &meter).await?;
                    false
                }
                Source::Playlist { url } => {
                    let segments = read_playlist(client, url, &track.headers).await?;
                    segments::fetch(client, segments, &track.headers, &path, &meter).await?;
                    true
                }
                Source::Pieces(segments) => {
                    segments::fetch(client, segments.clone(), &track.headers, &path, &meter).await?;
                    true
                }
            };
            stored.push(StoredTrack { path, needs_remux });
        }
        Ok(stored)
    };
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(AppError::cancelled().into()),
        () = meter.publish(report) => unreachable!("the meter runs until it is dropped"),
        result = work => result,
    }
}

async fn read_playlist(client: &WebClient, url: &str, headers: &Headers) -> Result<Vec<Segment>, Failure> {
    const MAX_PLAYLIST_BYTES: usize = 32 * 1024 * 1024;
    let body = client.read(0, url, headers, MAX_PLAYLIST_BYTES).await?;
    let unavailable = |message: &str| Failure::App(AppError::new(ErrorCode::FormatUnavailable, message));
    if !hls::is_playlist(&body.bytes) {
        // Protected servers answer strangers with an ordinary page.
        return Err(Failure::Status(403));
    }
    let playlist = hls::parse_media(&String::from_utf8_lossy(&body.bytes), &body.url);
    if playlist.is_protected {
        return Err(AppError::new(ErrorCode::DrmProtected,
            "This video is DRM-protected and cannot be downloaded.").into());
    }
    if !playlist.is_complete {
        return Err(unavailable("Live streams are unavailable in this portable. Use a recorded video link."));
    }
    if playlist.segments.is_empty() {
        return Err(unavailable("The source returned an empty playlist."));
    }
    Ok(playlist.segments)
}

fn storage_error(_: std::io::Error) -> Failure {
    Failure::App(AppError::new(ErrorCode::Storage,
        "The file could not be saved. Check free space and folder permissions."))
}
