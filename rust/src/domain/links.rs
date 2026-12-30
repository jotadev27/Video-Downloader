//! Decide which addresses may be opened at all.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use url::{Host, Url};

/// Parse a link typed by the user or found in a page.
///
/// # Errors
/// Returns the explanation to show when the link is not a public web address.
///
/// ```
/// use video_downloader::domain::links::public_url;
/// assert!(public_url("https://example.com/video").is_ok());
/// assert!(public_url("http://192.168.0.1/video").is_err());
/// assert!(public_url("http://2130706433/").is_err()); // 127.0.0.1 in disguise
/// ```
pub fn public_url(value: &str) -> Result<Url, &'static str> {
    let text = value.trim();
    if text.chars().any(|c| (c as u32) < 32 || c as u32 == 127) || text.contains('\\') {
        return Err("URLs containing control characters or backslashes are not accepted.");
    }
    let url = Url::parse(text).map_err(|error| match error {
        url::ParseError::InvalidPort => "Enter a URL with a valid port number.",
        _ => "Enter a valid HTTP or HTTPS video URL.",
    })?;
    // `https:example` and `https:///example` are repaired by browsers; reject them.
    let explicit = text.split_once("://").is_some_and(|(_, rest)| !rest.starts_with('/'));
    if !matches!(url.scheme(), "http" | "https") || !explicit {
        return Err("Enter a valid HTTP or HTTPS video URL.");
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("URLs containing credentials are not accepted.");
    }
    match url.host() {
        None => return Err("Enter a valid HTTP or HTTPS video URL."),
        Some(Host::Domain(name)) => {
            let name = name.trim_end_matches('.');
            if name.is_empty() {
                return Err("Enter a valid HTTP or HTTPS video URL.");
            }
            if name == "localhost" || name.ends_with(".localhost") || name == "localhost.localdomain"
                || name.ends_with(".local")
            {
                return Err("Local network addresses are not accepted.");
            }
        }
        Some(Host::Ipv4(address)) if !is_public(IpAddr::V4(address)) => return Err(PRIVATE_ADDRESS),
        Some(Host::Ipv6(address)) if !is_public(IpAddr::V6(address)) => return Err(PRIVATE_ADDRESS),
        Some(_) => {}
    }
    Ok(url)
}

const PRIVATE_ADDRESS: &str = "Private and local network addresses are not accepted.";

/// Validate an optional proxy address. Unlike links, a proxy may be local.
///
/// # Errors
/// Returns the explanation to show beside the field.
pub fn proxy_url(value: &str) -> Result<Option<String>, &'static str> {
    let proxy = value.trim();
    if proxy.is_empty() {
        return Ok(None);
    }
    if proxy.chars().any(|c| (c as u32) < 32 || c as u32 == 127) {
        return Err("Proxy URLs containing control characters are not accepted.");
    }
    let scheme = proxy.split_once("://").map(|(scheme, _)| scheme.to_ascii_lowercase());
    if !matches!(scheme.as_deref(), Some("http" | "https" | "socks4" | "socks5" | "socks5h")) {
        return Err("Use an HTTP, HTTPS, SOCKS4, or SOCKS5 proxy URL.");
    }
    match Url::parse(proxy) {
        Ok(url) if url.host_str().is_some_and(|host| !host.is_empty()) => Ok(Some(proxy.to_owned())),
        Err(url::ParseError::InvalidPort) => Err("Enter a proxy URL with a valid port number."),
        _ => Err("Enter a valid proxy URL."),
    }
}

/// True for addresses on the public internet.
///
/// Follows the IANA special-purpose registries. Multicast is refused as well,
/// because no video server is reached that way.
pub fn is_public(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => is_public_v4(address),
        IpAddr::V6(address) => is_public_v6(address),
    }
}

fn is_public_v4(address: Ipv4Addr) -> bool {
    let [a, b, c, d] = address.octets();
    match (a, b, c) {
        (192, 0, 0) => matches!(d, 9 | 10),
        (0 | 10 | 127, ..) | (224..=255, ..) => false,
        (100, 64..=127, _) | (169, 254, _) | (172, 16..=31, _) | (192, 168, _) => false,
        (192, 0, 2) | (198, 18..=19, _) | (198, 51, 100) | (203, 0, 113) => false,
        _ => true,
    }
}

fn is_public_v6(address: Ipv6Addr) -> bool {
    if let Some(mapped) = address.to_ipv4_mapped() {
        return is_public_v4(mapped);
    }
    let s = address.segments();
    match s {
        // Loopback, unspecified and the obsolete IPv4-compatible range.
        [0, 0, 0, 0, 0, 0, ..] => false,
        // NAT64 carries an IPv4 destination in its last 32 bits.
        [0x64, 0xff9b, 0, 0, 0, 0, high, low] => {
            let [a, b] = high.to_be_bytes();
            let [c, d] = low.to_be_bytes();
            is_public_v4(Ipv4Addr::new(a, b, c, d))
        }
        [0x64, 0xff9b, 1, ..] | [0x100, 0, 0, 0, ..] => false,
        [0x2001, 1, 0, 0, 0, 0, 0, 1 | 2] | [0x2001, 3, ..] | [0x2001, 4, 0x112, ..] => true,
        [0x2001, 0x20..=0x3f, ..] => true,
        [0x2001, 0..=0x1ff, ..] | [0x2001, 0xdb8, ..] | [0x2002, ..] => false,
        [0x3fff, 0..=0xfff, ..] => false,
        [first, ..] => !matches!(first, 0xfc00..=0xfdff | 0xfe80..=0xfebf | 0xfec0..=0xffff),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_to_the_local_network_are_refused() {
        for link in [
            "http://localhost/a", "http://printer.local/", "http://127.0.0.1/", "http://[::1]/",
            "http://10.0.0.1/", "http://169.254.169.254/latest", "http://[::ffff:192.168.1.1]/",
            "http://0x7f.1/", "http://user:pass@example.com/", "ftp://example.com/", "file:///c:/a",
            "https:example.com", "https:///example.com", "http://example.com\\@127.0.0.1/",
            "https://example.com:99999/", "", "hello", "http://[fd00::1]/", "http://[64:ff9b::7f00:1]/",
        ] {
            assert!(public_url(link).is_err(), "{link}");
        }
    }

    #[test]
    fn public_links_are_kept() {
        for link in ["https://example.com/a?b=c#d", " http://1.1.1.1:8080/x ", "https://[2606:4700::1111]/"] {
            assert!(public_url(link).is_ok(), "{link}");
        }
    }

    #[test]
    fn proxies_may_be_local() {
        assert_eq!(proxy_url("  "), Ok(None));
        assert!(proxy_url("socks5://127.0.0.1:1080").unwrap().is_some());
        assert!(proxy_url("http://user:pass@proxy.example:3128").unwrap().is_some());
        for bad in ["ftp://x", "127.0.0.1:1080", "socks5://", "http://a:99999", "http://a\u{7}b"] {
            assert!(proxy_url(bad).is_err(), "{bad}");
        }
    }
}
