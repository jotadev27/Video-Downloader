//! Turn results into the texts of the window.

use std::path::Path;

use url::Url;
use video_downloader::domain::text::{display_text, format_bytes, format_duration};
use video_downloader::domain::{VideoInfo, VideoQuality};

use super::generated::Video;

pub const IDLE_HINT: &str = "Works with direct video files, streams and most pages that have a video player.";

/// Real elapsed waits, so the user knows a slow page has not frozen the app.
pub fn inspection_stage(seconds: f64) -> &'static str {
    match seconds {
        ..3.0 => "Checking the link…",
        ..12.0 => "Opening the page to find the main video…",
        _ => "Still looking. Some pages start their player slowly…",
    }
}

pub fn duration_text(info: &VideoInfo) -> String {
    info.duration_seconds.filter(|seconds| *seconds > 0).map(|seconds| format_duration(Some(seconds as f64)))
        .unwrap_or_default()
}

pub fn video(info: &VideoInfo, link: &str) -> Video {
    let duration = duration_text(info);
    let host = Url::parse(link).ok().and_then(|url| url.host_str().map(str::to_owned)).unwrap_or_default();
    let known = if duration.is_empty() { "Length not reported" } else { &duration };
    let details = [Some(known), Some(host.trim_start_matches("www.")), info.uploader.as_deref()];
    let details = details.into_iter().flatten().filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" · ");
    Video {
        title: display_text(&info.title, "Untitled video").into(),
        details: display_text(&details, "").into(),
        duration: duration.into(),
    }
}

/// Name the extremes, which is what most people choose.
pub fn quality_labels(qualities: &[VideoQuality]) -> Vec<String> {
    let last = qualities.len().saturating_sub(1);
    qualities.iter().enumerate().map(|(index, quality)| match index {
        _ if quality.height == 0 => quality.label(),
        0 => format!("Best · {}", quality.label()),
        _ if index == last => format!("Smallest · {}", quality.label()),
        _ => quality.label(),
    }).collect()
}

/// Shorten a path in the middle, where it matters least.
pub fn short_path(path: &Path) -> String {
    const LONGEST: usize = 56;
    let text = display_text(&path.to_string_lossy(), "");
    let letters: Vec<char> = text.chars().collect();
    if letters.len() <= LONGEST {
        return text;
    }
    let part = |range: &[char]| range.iter().collect::<String>();
    format!("{}…{}", part(&letters[..20]), part(&letters[letters.len() - (LONGEST - 21)..]))
}

pub fn file_text(path: &Path) -> String {
    let name = display_text(&path.file_name().unwrap_or_default().to_string_lossy(), "");
    match path.metadata() {
        Ok(data) => format!("{name} · {}", format_bytes(Some(data.len() as f64))),
        Err(_) => name,
    }
}
