//! Build file names that every supported system accepts.

/// Replace characters that Windows forbids by look-alikes and trim the rest.
///
/// ```
/// use video_downloader::domain::names::file_stem;
/// assert_eq!(file_stem("What? A/B: test"), "What？ A⧸B： test");
/// assert_eq!(file_stem("..."), "Video");
/// assert_eq!(file_stem("CON"), "_CON");
/// ```
pub fn file_stem(title: &str) -> String {
    let replaced: String = title
        .chars()
        .filter_map(|c| match c {
            '\n' | '\t' => Some(' '),
            '/' => Some('⧸'),
            '\\' => Some('⧹'),
            '"' | '*' | ':' | '<' | '>' | '?' | '|' => char::from_u32(c as u32 + 0xfee0),
            c if c.is_control() => None,
            c => Some(c),
        })
        .collect();
    let mut stem = String::new();
    // NTFS and ext4 limit names to 255 units; leave room for " (999).webm".
    for c in replaced.split_whitespace().collect::<Vec<_>>().join(" ").chars() {
        if stem.len() + c.len_utf8() > 200 {
            break;
        }
        stem.push(c);
    }
    let stem = stem.trim_start_matches(['.', ' ']).trim_end_matches(['.', ' ']);
    if stem.is_empty() {
        return "Video".into();
    }
    if is_reserved(stem) { format!("_{stem}") } else { stem.into() }
}

/// Device names that Windows refuses even with an extension.
fn is_reserved(stem: &str) -> bool {
    let base = stem.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let numbered = |prefix: &str| {
        base.strip_prefix(prefix).is_some_and(|n| n.len() == 1 && matches!(n.as_bytes()[0], b'1'..=b'9'))
    };
    matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT")
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn any_title_becomes_a_usable_name(title in "\\PC*|.*") {
            let stem = file_stem(&title);
            prop_assert!(!stem.is_empty() && stem.len() <= 201);
            let forbidden = |c: char| "\"*:<>?|/\\".contains(c) || c.is_control();
            prop_assert!(!stem.contains(forbidden));
            prop_assert!(!stem.ends_with(['.', ' ']) && !stem.starts_with('.'));
        }
    }
}
