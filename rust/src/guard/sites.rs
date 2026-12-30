//! Match known malicious domains locally. Browsing addresses are never sent out.

use std::borrow::Cow;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant, SystemTime};
use std::{env, fs, thread};

use crate::domain::{AppError, ErrorCode, Result};
use crate::runtime;

const FEED_URL: &str =
    "https://raw.githubusercontent.com/hagezi/dns-blocklists/main/wildcard/tif.mini-onlydomains.txt";
const MAX_FEED_BYTES: usize = 8 * 1024 * 1024;
const UPDATE_INTERVAL: Duration = Duration::from_secs(8 * 3600);
const RETRY_INTERVAL: Duration = Duration::from_secs(600);
static BUNDLED: &str = include_str!("../../../src/video_downloader/assets/threat-domains.txt");

/// A searchable list that keeps the original text instead of one string per host.
struct DomainList {
    text: Cow<'static, str>,
    /// Position and length of each host, ordered by host.
    index: Vec<(u32, u8)>,
    rewritten: HashSet<String>,
}

impl DomainList {
    fn parse(text: Cow<'static, str>) -> Option<Self> {
        // Reject error pages and unrelated responses instead of caching them.
        if text.len() > MAX_FEED_BYTES || !text.contains("# Title: HaGeZi's Threat Intelligence Feeds") {
            return None;
        }
        let mut index = Vec::with_capacity(text.len() / 18);
        let mut rewritten = HashSet::new();
        for line in text.lines().filter(|line| !line.is_empty() && !line.starts_with('#')) {
            match hostname(line) {
                Some(host) if host == line => {
                    let offset = line.as_ptr() as usize - text.as_ptr() as usize;
                    index.push((offset as u32, line.len() as u8));
                }
                Some(host) => {
                    rewritten.insert(host.into_owned());
                }
                None => {}
            }
        }
        index.sort_unstable_by(|a, b| slice(&text, *a).cmp(slice(&text, *b)));
        (index.len() + rewritten.len() >= 50).then_some(Self { text, index, rewritten })
    }

    fn contains(&self, host: &str) -> bool {
        self.rewritten.contains(host)
            || self.index.binary_search_by(|entry| slice(&self.text, *entry).cmp(host)).is_ok()
    }

    /// True when the host or any parent domain is listed.
    fn blocks(&self, host: &str) -> bool {
        let mut rest = host;
        while rest.contains('.') {
            if self.contains(rest) {
                return true;
            }
            rest = rest.split_once('.').map_or("", |(_, parent)| parent);
        }
        false
    }
}

fn slice(text: &str, (offset, length): (u32, u8)) -> &str {
    &text[offset as usize..offset as usize + length as usize]
}

/// Normalize a host name, or return None when it is not a valid domain.
fn hostname(value: &str) -> Option<Cow<'_, str>> {
    let trimmed = value.trim().trim_end_matches('.');
    let host: Cow<'_, str> = if !trimmed.is_ascii() {
        idna::domain_to_ascii(trimmed).ok()?.into()
    } else if trimmed.bytes().any(|b| b.is_ascii_uppercase()) {
        trimmed.to_ascii_lowercase().into()
    } else {
        trimmed.into()
    };
    let valid_label = |label: &str| {
        (1..=63).contains(&label.len())
            && label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    };
    (host.len() <= 253 && host.contains('.') && host.split('.').all(valid_label)).then_some(host)
}

#[derive(Default)]
struct State {
    list: Option<Arc<DomainList>>,
    checked_at: Option<SystemTime>,
    attempted_at: Option<Instant>,
}

/// Keeps the threat list loaded and current.
pub struct SiteGuard {
    cache: PathBuf,
    state: Mutex<State>,
    status: RwLock<&'static str>,
}

const FRESH: &str = "Site protection: known-threat list available";
const UPDATING: &str = "Site protection: cached list · updating";
const UPDATED: &str = "Site protection: known-threat list updated";
const STALE: &str = "Site protection: cached list · update unavailable";
const MISSING: &str = "Site protection unavailable: no threat list";

impl Default for SiteGuard {
    fn default() -> Self {
        let data = runtime::portable_data().unwrap_or_else(|| {
            env::var_os("XDG_DATA_HOME").filter(|value| !value.is_empty()).map(PathBuf::from)
                .or_else(|| dirs::home_dir().map(|home| home.join(".local/share")))
                .unwrap_or_else(env::temp_dir)
                .join("VideoDownloader")
        });
        Self::with_cache(data.join("site-protection"))
    }
}

impl SiteGuard {
    pub fn with_cache(folder: PathBuf) -> Self {
        Self {
            cache: folder.join("threat-domains.txt"),
            state: Mutex::default(),
            status: RwLock::new("Site protection: known-threat check runs when you inspect a link"),
        }
    }

    /// A guard with a fixed list, for tests and the self-test.
    pub fn with_list(text: String) -> Option<Self> {
        let list = DomainList::parse(text.into())?;
        let guard = Self::with_cache(PathBuf::new());
        *guard.lock() = State { list: Some(Arc::new(list)), checked_at: Some(SystemTime::now()), attempted_at: None };
        Some(guard)
    }

    pub fn status(&self) -> &'static str {
        *self.status.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn set_status(&self, status: &'static str) {
        *self.status.write().unwrap_or_else(PoisonError::into_inner) = status;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Return the loaded list, reading the newest local copy the first time.
    fn list(&self) -> Option<Arc<DomainList>> {
        let mut state = self.lock();
        if state.list.is_none() {
            let cached = fs::metadata(&self.cache).ok()
                .filter(|data| data.len() <= MAX_FEED_BYTES as u64)
                .and_then(|data| Some((fs::read_to_string(&self.cache).ok()?, data.modified().ok())))
                .and_then(|(text, date)| Some((DomainList::parse(text.into())?, date)));
            let (list, date) = match cached {
                Some((list, date)) => (Some(list), date),
                None => (DomainList::parse(BUNDLED.into()), None),
            };
            state.list = list.map(Arc::new);
            state.checked_at = date;
        }
        state.list.clone()
    }

    /// Read the local list ahead of the first inspection. Uses no network.
    pub fn preload(&self) {
        self.list();
    }

    /// Refresh an old list in the background; the local one protects meanwhile.
    pub fn prepare(self: &Arc<Self>, proxy: Option<&str>) {
        let loaded = self.list().is_some();
        {
            let mut state = self.lock();
            let fresh = state.checked_at.and_then(|date| date.elapsed().ok()).is_some_and(|age| age < UPDATE_INTERVAL);
            if loaded && fresh {
                self.set_status(FRESH);
                return;
            }
            if state.attempted_at.is_some_and(|at| at.elapsed() < RETRY_INTERVAL) {
                return;
            }
            state.attempted_at = Some(Instant::now());
        }
        self.set_status(UPDATING);
        let (guard, proxy) = (Arc::clone(self), proxy.map(str::to_owned));
        thread::spawn(move || {
            if guard.update(proxy.as_deref()).is_err() {
                guard.set_status(if loaded { STALE } else { MISSING });
            }
        });
    }

    /// Download the list now and wait for it.
    ///
    /// # Errors
    /// The previous list stays in use when the download fails.
    pub fn update(&self, proxy: Option<&str>) -> Result<()> {
        let failed = || AppError::new(ErrorCode::ProtectionUnavailable,
            "The threat-list update failed. The previous list is still in use.");
        // Only this fixed public address is requested, never one the user visits.
        let payload = runtime::network()
            .block_on(crate::net::fetch_fixed(FEED_URL, proxy, MAX_FEED_BYTES, Duration::from_secs(20)))
            .ok_or_else(failed)?;
        let text = String::from_utf8(payload).map_err(|_| failed())?;
        let list = DomainList::parse(text.clone().into()).ok_or_else(failed)?;
        self.save(&text).map_err(|_| failed())?;
        let mut state = self.lock();
        state.list = Some(Arc::new(list));
        state.checked_at = Some(SystemTime::now());
        self.set_status(UPDATED);
        Ok(())
    }

    fn save(&self, text: &str) -> std::io::Result<()> {
        let folder = self.cache.parent().ok_or(std::io::ErrorKind::NotFound)?;
        fs::create_dir_all(folder)?;
        let mut file = tempfile::NamedTempFile::new_in(folder)?;
        std::io::Write::write_all(&mut file, text.as_bytes())?;
        file.persist(&self.cache)?;
        Ok(())
    }

    /// # Errors
    /// `SiteBlocked` for listed hosts, `ProtectionUnavailable` without any list.
    pub fn ensure_allowed(&self, host: &str) -> Result<()> {
        let list = self.list().ok_or_else(|| AppError::new(ErrorCode::ProtectionUnavailable,
            "The site threat list is missing. Update site protection."))?;
        match hostname(host) {
            Some(host) if list.blocks(&host) => Err(AppError::new(ErrorCode::SiteBlocked,
                "This site is listed as a known threat (malware, phishing or scam). The request was blocked.")),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> String {
        let hosts: Vec<_> = (0..60).map(|n| format!("blocked-{n}.example")).collect();
        format!("# Title: HaGeZi's Threat Intelligence Feeds\n{}\nUPPER.example\nmañana.example\n", hosts.join("\n"))
    }

    #[test]
    fn listed_hosts_and_their_subdomains_are_blocked() {
        let guard = SiteGuard::with_list(sample()).unwrap();
        for host in ["blocked-7.example", "a.b.blocked-59.example", "BLOCKED-7.example.", "upper.example",
                     "xn--maana-pta.example"] {
            assert_eq!(guard.ensure_allowed(host).unwrap_err().code, ErrorCode::SiteBlocked, "{host}");
        }
        for host in ["example", "notblocked-7.example", "example.com", "blocked-7.example.org", "1.1.1.1"] {
            assert!(guard.ensure_allowed(host).is_ok(), "{host}");
        }
    }

    #[test]
    fn unrelated_or_short_lists_are_refused() {
        assert!(SiteGuard::with_list("<html>Not found</html>".into()).is_none());
        assert!(SiteGuard::with_list("# Title: HaGeZi's Threat Intelligence Feeds\na.example\n".into()).is_none());
    }

    #[test]
    fn bundled_list_works_without_any_download() {
        let folder = tempfile::tempdir().unwrap();
        let guard = SiteGuard::with_cache(folder.path().join("none"));
        let listed = BUNDLED.lines().find(|line| !line.starts_with('#') && line.contains('.')).unwrap();
        assert!(guard.ensure_allowed(listed).is_err());
        assert!(guard.ensure_allowed("example.com").is_ok());
    }
}
