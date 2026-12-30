//! Tell the full video apart from previews, trailers and advertisements.
//!
//! A page often requests short clips before its main player starts, so the order
//! of requests says nothing about which file the user wants. Each candidate is
//! measured from its playlist or header, and the longest one wins.

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use futures_util::future::join_all;
use regex::Regex;
use tokio::sync::Semaphore;
use tokio::time::timeout;
use url::Url;

use super::hls::{self, Master};
use crate::net::{Failure, Headers, WebClient};

const MAX_CANDIDATES: usize = 24;
const MAX_PLAYLIST_BYTES: usize = 8 * 1024 * 1024;
const HEADER_BYTES: usize = 256 * 1024;
/// Orders files whose duration cannot be read (about 2 Mbit/s).
const ASSUMED_BYTES_PER_SECOND: f64 = 250_000.0;

/// What was learned about one address.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MediaProbe {
    pub url: String,
    pub duration: Option<f64>,
    pub height: Option<u32>,
    pub size: Option<u64>,
    /// The address lists every resolution of the video.
    pub is_master: bool,
    /// Resolutions of an HLS master playlist.
    pub master: Option<Master>,
}

impl MediaProbe {
    fn weight(&self) -> f64 {
        self.duration.filter(|duration| *duration > 0.0)
            .unwrap_or(self.size.unwrap_or(0) as f64 / ASSUMED_BYTES_PER_SECOND)
    }
}

pub fn is_manifest(link: &str) -> bool {
    let path = Url::parse(link).map(|url| url.path().to_ascii_lowercase()).unwrap_or_default();
    path.ends_with(".m3u8") || path.ends_with(".mpd")
}

/// Length declared by a DASH manifest.
pub fn dash_duration(text: &str) -> Option<f64> {
    static PATTERN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"mediaPresentationDuration="P(?:(\d+)D)?T?(?:(\d+)H)?(?:(\d+)M)?(?:([\d.]+)S)?""#).expect("valid pattern")
    });
    let fields = PATTERN.captures(text)?;
    let part = |index: usize| fields.get(index).map_or(Some(0.0), |value| value.as_str().parse().ok());
    let total: f64 = part(1)? * 86400.0 + part(2)? * 3600.0 + part(3)? * 60.0 + part(4)?;
    (total > 0.0).then_some(total)
}

fn dash_height(text: &str) -> Option<u32> {
    static PATTERN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\bheight="(\d+)""#).expect("valid pattern"));
    PATTERN.captures_iter(text).filter_map(|fields| fields[1].parse().ok()).max()
}

/// Length declared by the movie header of an MP4 file.
pub fn mp4_duration(data: &[u8]) -> Option<f64> {
    let position = data.windows(4).position(|name| name == b"mvhd")?;
    let wide = *data.get(position + 4)? == 1;
    let (start, width) = if wide { (position + 24, 8) } else { (position + 16, 4) };
    let number = |bytes: &[u8]| bytes.iter().fold(0u64, |value, byte| value << 8 | u64::from(*byte));
    let scale = number(data.get(start..start + 4)?);
    let ticks = data.get(start + 4..start + 4 + width)?;
    if scale == 0 || ticks.iter().all(|byte| *byte == 0xff) {
        return None;
    }
    let duration = number(ticks) as f64 / scale as f64;
    (duration > 0.0).then_some(duration)
}

/// Measure one address.
///
/// # Errors
/// Returns the failure when the source refuses the request.
pub async fn probe_media(client: &WebClient, lane: usize, link: &str, headers: &Headers) -> Result<Option<MediaProbe>, Failure> {
    let manifest = is_manifest(link);
    let mut body = if manifest {
        client.read(lane, link, headers, MAX_PLAYLIST_BYTES).await?
    } else {
        let mut headers = headers.clone();
        headers.push(("Range".into(), format!("bytes=0-{}", HEADER_BYTES - 1)));
        headers.push(("Accept-Encoding".into(), "identity".into()));
        client.read(lane, link, &headers, HEADER_BYTES).await?
    };
    let mut probe = MediaProbe { url: link.into(), ..Default::default() };
    if hls::is_playlist(&body.bytes) {
        if !manifest && body.bytes.len() >= HEADER_BYTES {
            body = client.read(lane, link, headers, MAX_PLAYLIST_BYTES).await?;
        }
        let text = String::from_utf8_lossy(&body.bytes);
        let master = hls::parse_master(&text, &body.url);
        let Some(best) = master.variants.iter().max_by_key(|variant| (variant.height, variant.bandwidth)) else {
            probe.duration = hls::playlist_duration(&text);
            return Ok(Some(probe));
        };
        // Without this playlist the master is still the best description.
        if let Ok(playlist) = client.read(lane, &best.url, headers, MAX_PLAYLIST_BYTES).await {
            probe.duration = hls::playlist_duration(&String::from_utf8_lossy(&playlist.bytes));
        }
        probe.height = Some(best.height).filter(|height| *height > 0);
        probe.is_master = true;
        probe.master = Some(master);
        return Ok(Some(probe));
    }
    let start = &body.bytes[..body.bytes.len().min(4096)];
    if start.windows(4).any(|text| text == b"<MPD") {
        let text = String::from_utf8_lossy(&body.bytes);
        return Ok(Some(MediaProbe {
            duration: dash_duration(&text), height: dash_height(&text), is_master: true, ..probe
        }));
    }
    if manifest {
        return Ok(None);
    }
    probe.duration = mp4_duration(&body.bytes);
    probe.size = body.total;
    Ok(Some(probe))
}

/// The outcome of comparing every candidate.
#[derive(Debug, Default)]
pub struct Selection {
    pub main: Option<MediaProbe>,
    /// At least one server refused this client.
    pub rejected: bool,
}

/// Find the longest candidate, preferring the one offering every resolution.
pub async fn select_main_media(client: &WebClient, candidates: Vec<(String, Headers)>) -> Selection {
    let slots = Arc::new(Semaphore::new(8));
    let probes = ordered(candidates).into_iter().enumerate().map(|(lane, (link, headers))| {
        let slots = Arc::clone(&slots);
        async move {
            let _slot = slots.acquire().await;
            // Private media addresses are never exposed through probe errors.
            match timeout(Duration::from_secs(12), probe_media(client, lane, &link, &headers)).await {
                Ok(result) => result,
                Err(_) => Err(Failure::Transport),
            }
        }
    });
    let results = join_all(probes).await;
    let rejected = results.iter().any(|result| result.as_ref().is_err_and(Failure::is_rejection));
    Selection { main: longest(results.into_iter().filter_map(|result| result.ok().flatten())), rejected }
}

/// Playlists first, without repeats, within a fixed amount of work.
fn ordered(candidates: Vec<(String, Headers)>) -> Vec<(String, Headers)> {
    let mut seen = std::collections::HashSet::new();
    let mut unique: Vec<_> = candidates.into_iter().filter(|(link, _)| seen.insert(link.clone())).collect();
    unique.sort_by_key(|(link, _)| !is_manifest(link));
    unique.truncate(MAX_CANDIDATES);
    unique
}

/// Pick the main video from measured candidates.
pub fn longest(probes: impl IntoIterator<Item = MediaProbe>) -> Option<MediaProbe> {
    let probes: Vec<_> = probes.into_iter().collect();
    let longest = probes.iter().map(MediaProbe::weight).fold(0.0, f64::max);
    if longest <= 0.0 {
        return None;
    }
    let rank = |probe: &MediaProbe| (probe.is_master, probe.duration.is_some(), probe.height, probe.size);
    // Renditions of one film differ by fractions of a second.
    let mut best: Option<MediaProbe> = None;
    for probe in probes.into_iter().filter(|probe| probe.weight() >= longest * 0.97) {
        if best.as_ref().is_none_or(|current| rank(&probe) > rank(current)) {
            best = Some(probe);
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn probe(url: &str, duration: Option<f64>, size: Option<u64>, is_master: bool) -> MediaProbe {
        MediaProbe { url: url.into(), duration, size, is_master, ..Default::default() }
    }

    #[test]
    fn a_long_video_wins_over_earlier_clips() {
        let best = longest([
            probe("clip", Some(5.0), Some(900_000), false),
            probe("rendition", Some(4210.0), None, false),
            probe("master", Some(4200.0), None, true),
            probe("ad", Some(30.0), None, true),
        ]);
        assert_eq!(best.unwrap().url, "master");
    }

    #[test]
    fn size_orders_files_without_a_duration() {
        let best = longest([probe("clip", Some(5.0), None, false), probe("film", None, Some(900 << 20), false)]);
        assert_eq!(best.unwrap().url, "film");
        assert!(longest([probe("empty", None, None, true)]).is_none());
    }

    #[test]
    fn durations_are_read_from_headers() {
        assert_eq!(dash_duration(r#"<MPD mediaPresentationDuration="PT1H10M5.5S">"#), Some(4205.5));
        assert_eq!(dash_duration(r#"<MPD mediaPresentationDuration="P1DT1S">"#), Some(86401.0));
        assert_eq!(dash_duration(r#"<MPD mediaPresentationDuration="PT0S">"#), None);
        let mut header = b"....mvhd\0\0\0\0\0\0\0\0\0\0\0\0".to_vec();
        header.extend(1000u32.to_be_bytes());
        header.extend(5500u32.to_be_bytes());
        assert_eq!(mp4_duration(&header), Some(5.5));
        assert_eq!(mp4_duration(&header[..20]), None);
    }

    proptest! {
        #[test]
        fn damaged_headers_never_panic(mut data in proptest::collection::vec(any::<u8>(), 0..64), at in 0usize..64) {
            let at = at.min(data.len());
            data.splice(at..at, *b"mvhd");
            mp4_duration(&data);
        }
    }
}
