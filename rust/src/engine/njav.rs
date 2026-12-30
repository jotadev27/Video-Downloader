//! Read one site's public playlist address without running its scripts.

use std::sync::LazyLock;

use regex::{Captures, Regex};
use url::Url;

fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("valid pattern")
}

/// True for the pages this module understands.
pub fn supports(url: &Url) -> bool {
    static PATH: LazyLock<Regex> = LazyLock::new(|| pattern(r"^/(?:[a-z]{2}/)?[\w-]+/?$"));
    matches!(url.host_str(), Some("njavtv.com" | "www.njavtv.com")) && PATH.is_match(url.path())
}

fn in_base(mut number: usize, base: usize) -> String {
    const DIGITS: &[u8; 62] = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
    let mut text = Vec::new();
    loop {
        text.push(DIGITS[number % base]);
        number /= base;
        if number == 0 {
            break;
        }
    }
    text.iter().rev().map(|digit| *digit as char).collect()
}

/// Find the playlist inside packed player code. This is text substitution only.
pub fn playlist_from_page(page: &str) -> Option<String> {
    static PACKED: LazyLock<Regex> = LazyLock::new(|| pattern(r"\}\('(.+)',(\d+),(\d+),'([^']+)'\.split\('\|'\)"));
    static WORD: LazyLock<Regex> = LazyLock::new(|| pattern(r"\b\w+\b"));
    static SOURCE: LazyLock<Regex> = LazyLock::new(|| pattern(r#"\bsource\s*=\s*\\?['"](https?://[^'"\\\s]+)"#));
    if page.len() > 2 * 1024 * 1024 {
        return None;
    }
    PACKED.captures_iter(page).find_map(|fields| {
        let (code, symbols) = (&fields[1], fields[4].split('|').collect::<Vec<_>>());
        let (base, count): (usize, usize) = (fields[2].parse().ok()?, fields[3].parse().ok()?);
        if code.len() > 256 * 1024 || !(2..=62).contains(&base) || !(1..=symbols.len().min(4096)).contains(&count) {
            return None;
        }
        let words: std::collections::HashMap<String, &str> = (0..count)
            .filter(|index| !symbols[*index].is_empty()).map(|index| (in_base(index, base), symbols[index])).collect();
        let decoded = WORD.replace_all(code, |word: &Captures| {
            words.get(&word[0]).map_or_else(|| word[0].to_owned(), |symbol| (*symbol).to_owned())
        });
        let link = SOURCE.captures(&decoded)?[1].to_owned();
        Url::parse(&link).ok()?.path().to_ascii_lowercase().ends_with(".m3u8").then_some(link)
    })
}

/// Read `<meta property="og:NAME" content="…">`.
pub fn page_property(page: &str, name: &str) -> Option<String> {
    static META: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?is)<meta\s[^>]*>"));
    let attribute = |tag: &str, key: &str| {
        pattern(&format!(r#"(?is)\b{key}\s*=\s*(?:"([^"]*)"|'([^']*)')"#)).captures(tag)
            .and_then(|fields| fields.get(1).or(fields.get(2)).map(|value| value.as_str().to_owned()))
    };
    let text = META.find_iter(page).map(|tag| tag.as_str())
        .find(|tag| attribute(tag, "property").is_some_and(|value| value == format!("og:{name}")))
        .and_then(|tag| attribute(tag, "content"))?;
    let plain = [("&quot;", "\""), ("&#039;", "'"), ("&#39;", "'"), ("&lt;", "<"), ("&gt;", ">"), ("&amp;", "&")]
        .iter().fold(text, |text, (code, c)| text.replace(code, c));
    Some(plain.trim().to_owned()).filter(|text| !text.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_source_is_found_without_running_code() {
        let page = r"<script>eval(function(p,a,c,k,e,d){return p}('0=\'1://2.3/4/5.6\';',10,7,'source|https|media|example|film|playlist|m3u8'.split('|'),0,{}))</script>";
        assert_eq!(playlist_from_page(page).as_deref(), Some("https://media.example/film/playlist.m3u8"));
        assert_eq!(playlist_from_page("}('0',99,1,'a'.split('|')"), None);
        assert_eq!(playlist_from_page("}('0',10,9,'a'.split('|')"), None);
    }

    #[test]
    fn only_video_pages_of_the_site_match() {
        let matches = |link: &str| supports(&Url::parse(link).unwrap());
        assert!(matches("https://njavtv.com/en/abc-123") && matches("https://www.njavtv.com/abc"));
        assert!(!matches("https://njavtv.com.example/abc") && !matches("https://njavtv.com/en/a/b"));
    }

    #[test]
    fn page_details_are_decoded() {
        let page = r#"<meta content="A &amp; B" property="og:title"><meta property='og:image' content='https://x/c.jpg'>"#;
        assert_eq!(page_property(page, "title").as_deref(), Some("A & B"));
        assert_eq!(page_property(page, "image").as_deref(), Some("https://x/c.jpg"));
        assert_eq!(page_property(page, "video"), None);
    }
}
