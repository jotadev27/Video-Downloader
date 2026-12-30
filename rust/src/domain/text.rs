//! Turn numbers and untrusted text into something readable.

use unicode_general_category::{GeneralCategory, get_general_category};
use unicode_normalization::UnicodeNormalization;

/// ```
/// use video_downloader::domain::text::format_bytes;
/// assert_eq!(format_bytes(Some(1536.0)), "1.5 KB");
/// assert_eq!(format_bytes(None), "—");
/// ```
pub fn format_bytes(value: Option<f64>) -> String {
    let Some(mut amount) = value.filter(|value| *value >= 0.0) else { return "—".into() };
    for unit in ["B", "KB", "MB", "GB"] {
        if amount < 1024.0 {
            return if unit == "B" { format!("{amount:.0} B") } else { format!("{amount:.1} {unit}") };
        }
        amount /= 1024.0;
    }
    format!("{amount:.1} TB")
}

/// ```
/// use video_downloader::domain::text::format_duration;
/// assert_eq!(format_duration(Some(4212.9)), "1:10:12");
/// assert_eq!(format_duration(Some(5.0)), "00:05");
/// ```
pub fn format_duration(seconds: Option<f64>) -> String {
    let Some(seconds) = seconds.filter(|value| *value >= 0.0) else { return "—".into() };
    let total = seconds as u64;
    let (hours, minutes, seconds) = (total / 3600, total / 60 % 60, total % 60);
    if hours > 0 { format!("{hours}:{minutes:02}:{seconds:02}") } else { format!("{minutes:02}:{seconds:02}") }
}

/// Return one line that shows untrusted text without hidden formatting.
///
/// Direction controls could make a title appear to say something else.
pub fn display_text(value: &str, fallback: &str) -> String {
    const MAX_LENGTH: usize = 500;
    let cleaned: String = value
        .nfc()
        .filter(|c| !is_direction_control(*c))
        .filter(|c| get_general_category(*c) != GeneralCategory::Control)
        .collect();
    let compact = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = compact.chars().take(MAX_LENGTH).collect();
    if short.is_empty() { fallback.into() } else { short }
}

fn is_direction_control(c: char) -> bool {
    matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_direction_marks_are_removed() {
        assert_eq!(display_text("video\u{202e}4pm.exe", ""), "video4pm.exe");
        assert_eq!(display_text(" a \u{a0} b\u{3000}c ", ""), "a b c");
        assert_eq!(display_text("\u{202e}\u{0}", "Video"), "Video");
        assert_eq!(display_text(&"x".repeat(900), "").len(), 500);
    }
}
