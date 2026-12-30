//! Confirm that a file really contains a video before the user receives it.

use std::ops::ControlFlow;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::domain::{AppError, ErrorCode, Result};
use crate::process::{self, Line, Stopped};
use crate::runtime::{find_tool, hidden_command};

const CONTAINERS: [&str; 6] = ["mov", "mp4", "matroska", "webm", "avi", "mpegts"];

pub fn is_available() -> bool {
    find_tool("ffprobe").is_some()
}

fn invalid() -> AppError {
    AppError::new(ErrorCode::FormatUnavailable,
        "The downloaded file is not a recognized video with a usable video stream. The file was not saved.")
}

/// Return the height of the video stream, reading only the start of the file.
///
/// # Errors
/// `FormatUnavailable` when the file is not a playable video.
pub fn validate(path: &Path, cancel: &CancellationToken) -> Result<u32> {
    let ffprobe = find_tool("ffprobe").ok_or_else(|| {
        AppError::new(ErrorCode::Engine, "FFprobe is missing. Restore the complete application package.")
    })?;
    let mut command = hidden_command(&ffprobe);
    command.args(["-v", "error", "-max_alloc", "67108864", "-protocol_whitelist", "file",
        "-format_whitelist", "mov,matroska,webm,avi,mpegts", "-probesize", "5242880",
        "-analyzeduration", "5000000",
        // Uppercase V excludes attached pictures and album artwork.
        "-select_streams", "V",
        "-show_entries", "format=format_name:stream=codec_type,codec_name,width,height", "-of", "json"])
        .arg(path);
    let mut output = String::new();
    let finished = process::run(command, "", Some(Duration::from_secs(30)), cancel, |line| {
        // Diagnostics could contain a source's file name or tags; drop them.
        if let Line::Out(line) = line {
            output += &line;
        }
        if output.len() > 512 * 1024 { ControlFlow::Break(()) } else { ControlFlow::Continue(()) }
    });
    match finished {
        Ok(true) => parse(&output).ok_or_else(invalid),
        Ok(false) | Err(Stopped::ByCaller) => Err(invalid()),
        Err(Stopped::Cancelled) => Err(AppError::cancelled()),
        Err(Stopped::TimedOut) => Err(AppError::new(ErrorCode::FormatUnavailable,
            "Video validation timed out. The file was not saved.")),
        Err(Stopped::NotStarted) => Err(AppError::new(ErrorCode::Engine, "FFprobe could not start.")),
    }
}

fn parse(output: &str) -> Option<u32> {
    let data: Value = serde_json::from_str(output).ok()?;
    let format = data.pointer("/format/format_name")?.as_str()?;
    if !format.split(',').any(|name| CONTAINERS.contains(&name)) {
        return None;
    }
    data.get("streams")?.as_array()?.iter()
        .filter(|stream| stream["codec_type"] == "video")
        .filter(|stream| !matches!(stream["codec_name"].as_str(), None | Some("unknown" | "none")))
        .filter(|stream| stream["width"].as_u64().is_some_and(|width| width > 0))
        .filter_map(|stream| stream["height"].as_u64()?.try_into().ok())
        .filter(|height| *height > 0)
        .max()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_real_video_streams_count() {
        let video = r#"{"format":{"format_name":"mov,mp4"},"streams":[{"codec_type":"video","codec_name":"h264","width":1280,"height":720}]}"#;
        assert_eq!(parse(video), Some(720));
        for bad in [
            r#"{"format":{"format_name":"mov,mp4"},"streams":[]}"#,
            r#"{"format":{"format_name":"png_pipe"},"streams":[{"codec_type":"video","codec_name":"png","width":1,"height":1}]}"#,
            r#"{"format":{"format_name":"mp4"},"streams":[{"codec_type":"video","codec_name":"unknown","width":9,"height":9}]}"#,
            "", "[]",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }
}
