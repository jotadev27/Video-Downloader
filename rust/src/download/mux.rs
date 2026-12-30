//! Join downloaded streams into one playable file.

use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::{fs, io};

use tokio_util::sync::CancellationToken;

use super::StoredTrack;
use crate::domain::{AppError, ErrorCode, Result};
use crate::process;
use crate::runtime::{find_tool, hidden_command};

/// Produce `media.<extension>` in `folder` and return its path.
///
/// Streams are copied, never re-encoded, so no quality is lost.
///
/// # Errors
/// Fails when the streams cannot form a video file.
pub fn join(tracks: &[StoredTrack], extension: &str, folder: &Path, cancel: &CancellationToken) -> Result<PathBuf> {
    if let [track] = tracks && !track.needs_remux {
        let target = folder.join(format!("media.{extension}"));
        fs::rename(&track.path, &target).map_err(|_| storage())?;
        return Ok(target);
    }
    let ffmpeg = find_tool("ffmpeg").ok_or_else(|| {
        AppError::new(ErrorCode::Engine, "FFmpeg is missing. Restore the complete application package.")
    })?;
    // Matroska accepts the few codecs that MP4 does not.
    for extension in ["mp4", "mkv"] {
        let target = folder.join(format!("media.{extension}"));
        let mut command = hidden_command(&ffmpeg);
        // Only local files are read; the network stays behind the guard.
        command.args(["-v", "error", "-nostdin", "-y"]);
        for track in tracks {
            command.args(["-protocol_whitelist", "file,pipe,crypto,data", "-i"]).arg(&track.path);
        }
        if tracks.len() > 1 {
            command.args(["-map", "0:v:0", "-map", "1:a:0?"]);
        } else {
            command.args(["-map", "0", "-dn", "-ignore_unknown"]);
        }
        command.args(["-c", "copy"]).arg(&target);
        let finished = process::run(command, "", None, cancel, |_| ControlFlow::Continue(()));
        if finished.map_err(|stopped| stopped.into_app(""))? {
            for track in tracks {
                let _ = fs::remove_file(&track.path);
            }
            return Ok(target);
        }
        let _ = fs::remove_file(&target);
        if free_space_is_exhausted(folder) {
            return Err(storage());
        }
    }
    Err(AppError::new(ErrorCode::FormatUnavailable, "The downloaded streams could not be joined into a video."))
}

/// FFmpeg reports a full disk only as text; a small write tells the same.
fn free_space_is_exhausted(folder: &Path) -> bool {
    let probe = folder.join("space.part");
    let result = fs::write(&probe, vec![0; 1 << 20]);
    let _ = fs::remove_file(&probe);
    result.is_err_and(|error| error.kind() == io::ErrorKind::StorageFull)
}

fn storage() -> AppError {
    AppError::new(ErrorCode::Storage, "The file could not be saved. Check free space and folder permissions.")
}
