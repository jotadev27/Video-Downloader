//! Translate yt-dlp's messages into errors the user can act on.

use crate::domain::{AppError, ErrorCode};

/// Classify the text that yt-dlp printed before stopping.
pub fn explain(output: &str) -> AppError {
    let text = output.to_lowercase();
    let has = |markers: &[&str]| markers.iter().any(|marker| text.contains(marker));
    if has(&["site is listed as a known threat"]) {
        AppError::new(ErrorCode::SiteBlocked, "This site is listed as a known threat. The request was blocked.")
    } else if has(&["http error 401", "401 unauthorized", "private video", "login", "sign in", "log in", "logged in", "logged-in"]) {
        AppError::new(ErrorCode::AccessRequired,
            "The server rejected this video session or requires sign-in. Inspect the link again. \
             An account may be required for private videos.")
    } else if has(&["unsupported url", "no video formats found", "unable to extract", "http error 403"]) {
        AppError::new(ErrorCode::VerificationRequired,
            "This source is unsupported or requires browser verification. \
             VideoDownloader does not bypass site protection.")
    } else if has(&["404", "not found", "video is unavailable"]) {
        AppError::new(ErrorCode::NotFound, "The video could not be found or is unavailable.")
    } else if has(&["drm"]) {
        AppError::new(ErrorCode::DrmProtected, "This video is DRM-protected and cannot be downloaded.")
    } else if has(&["requested format is not available"]) {
        AppError::new(ErrorCode::FormatUnavailable,
            "The selected quality is no longer available. Inspect the link again.")
    } else if has(&["timed out", "failed to resolve", "name resolution", "connection refused", "failed to connect",
        "could not connect", "could not resolve host", "ssl certificate problem", "network is unreachable",
        "certificate verify failed", "tunnel connection failed", "proxy connect"])
    {
        AppError::new(ErrorCode::Network,
            "The source could not be reached. Check the connection or proxy and try again.")
    } else if has(&["no space", "permission denied", "read-only"]) {
        AppError::new(ErrorCode::Storage, "The file could not be saved. Check free space and folder permissions.")
    } else {
        AppError::new(ErrorCode::Engine, "The source could not be processed by the download engine.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_map_to_the_right_advice() {
        for (text, code) in [
            ("ERROR: Unsupported URL: https://x", ErrorCode::VerificationRequired),
            ("ERROR: [x] HTTP Error 403: Forbidden", ErrorCode::VerificationRequired),
            ("ERROR: [youtube] x: Private video. Sign in", ErrorCode::AccessRequired),
            ("ERROR: [vimeo] 7: The web client only works when logged-in.", ErrorCode::AccessRequired),
            ("ERROR: [x] HTTP Error 404: Not Found", ErrorCode::NotFound),
            ("ERROR: [x] This video is DRM protected", ErrorCode::DrmProtected),
            ("ERROR: Requested format is not available", ErrorCode::FormatUnavailable),
            ("ERROR: Unable to download: timed out", ErrorCode::Network),
            ("ERROR: [Errno 28] No space left on device", ErrorCode::Storage),
            ("ERROR: something new", ErrorCode::Engine),
        ] {
            assert_eq!(explain(text).code, code, "{text}");
        }
    }
}
