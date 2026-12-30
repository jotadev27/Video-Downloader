//! Find the video of an unknown page with an isolated, disposable Firefox.

mod bidi;
mod firefox;
mod inspect;
mod profile;

use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread::JoinHandle;

use serde_json::Value;
use url::Url;

use crate::domain::{AppError, ErrorCode, Result};
use crate::guard::NetworkGuard;
use crate::media::probe::is_manifest;
use crate::net::{Headers, USER_AGENT};
use crate::runtime::find_tool;

use firefox::Firefox;
use inspect::PageReport;

/// A cookie of the private session, kept in memory only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    pub secure: bool,
}

impl BrowserCookie {
    /// Read a cookie. Cookies sent with a request omit their host.
    fn read(cookie: &Value, sent_to: Option<&Url>) -> Option<Self> {
        if cookie["value"]["type"] != "string" {
            return None;
        }
        let host = sent_to.and_then(Url::host_str);
        Some(Self {
            name: cookie["name"].as_str()?.into(),
            value: cookie["value"]["value"].as_str()?.into(),
            domain: cookie["domain"].as_str().or(host)?.into(),
            path: cookie["path"].as_str().unwrap_or("/").into(),
            secure: cookie["secure"].as_bool().unwrap_or_else(|| sent_to.is_some_and(|url| url.scheme() == "https")),
        })
    }

    fn belongs_to(&self, host: &str) -> bool {
        let domain = self.domain.trim_start_matches('.');
        !domain.is_empty() && (host == domain || host.strip_suffix(domain).is_some_and(|rest| rest.ends_with('.')))
    }

    /// The cookie in `Set-Cookie` form.
    pub fn header(&self) -> String {
        let domain = if self.domain.starts_with('.') { format!("; Domain={}", self.domain) } else { String::new() };
        let secure = if self.secure { "; Secure" } else { "" };
        format!("{}={}{domain}; Path={}{secure}", self.name, self.value, self.path)
    }

    /// The cookie in the form yt-dlp reads. It accepts no cookie without domain.
    pub fn engine_text(&self) -> String {
        let secure = if self.secure { "; Secure" } else { "" };
        format!("{}={}; Domain={}; Path={}{secure}", self.name, self.value, self.domain, self.path)
    }

    /// An address that this cookie would be sent to.
    pub fn scope(&self) -> Option<Url> {
        let scheme = if self.secure { "https" } else { "http" };
        Url::parse(&format!("{scheme}://{}{}", self.domain.trim_start_matches('.'), self.path)).ok()
    }
}

/// What an opened page revealed about its video.
#[derive(Clone, Debug, Default)]
pub struct ResolvedPage {
    pub page_url: String,
    pub title: String,
    pub user_agent: String,
    /// Duration and height of the main player.
    pub duration: Option<f64>,
    pub height: Option<u32>,
    pub cookies: Vec<BrowserCookie>,
    pub covers: Vec<String>,
    /// Every media address the page used, with the headers of each request.
    pub candidates: Vec<(String, Headers)>,
}

impl ResolvedPage {
    /// Headers for one address: what the page sent, over sensible defaults.
    pub fn headers_for(&self, sent: &Headers) -> Headers {
        let mut headers = vec![
            ("Referer".to_owned(), self.page_url.clone()),
            ("User-Agent".to_owned(), self.user_agent.clone()),
        ];
        for (name, value) in sent {
            match headers.iter_mut().find(|(known, _)| known.eq_ignore_ascii_case(name)) {
                Some(header) => header.1.clone_from(value),
                None => headers.push((name.clone(), value.clone())),
            }
        }
        headers
    }
}

/// A started browser that has not opened any page yet.
struct Standby {
    address: mpsc::Sender<String>,
    report: mpsc::Receiver<Result<PageReport>>,
}

/// Opens unknown pages. Every session is erased when it ends.
pub struct BrowserResolver {
    guard: Arc<NetworkGuard>,
    standby: Mutex<Option<Standby>>,
    sessions: Mutex<Vec<JoinHandle<()>>>,
}

fn verification(message: &str) -> AppError {
    AppError::new(ErrorCode::VerificationRequired, message)
}

impl BrowserResolver {
    pub fn new(guard: Arc<NetworkGuard>) -> Self {
        Self { guard, standby: Mutex::default(), sessions: Mutex::default() }
    }

    /// Start the browser while the page is checked without it. Opens no page.
    pub fn prepare(&self) {
        let mut standby = self.standby.lock().unwrap_or_else(PoisonError::into_inner);
        if standby.is_none() && find_tool("firefox").is_some() {
            *standby = Some(self.launch());
        }
    }

    fn launch(&self) -> Standby {
        let (address, addresses) = mpsc::channel::<String>();
        let (reports, report) = mpsc::channel();
        let guard = Arc::clone(&self.guard);
        let session = std::thread::spawn(move || {
            let result = Firefox::start().and_then(|browser| {
                let result = inspect::open_page(&browser, &guard, &addresses);
                browser.close()?;
                result
            });
            // Nobody listens when the browser turned out not to be needed.
            if let Some(result) = result.transpose() {
                let _ = reports.send(result);
            }
        });
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        sessions.retain(|session| !session.is_finished());
        sessions.push(session);
        Standby { address, report }
    }

    /// Close a prepared browser that is not needed. Returns at once.
    pub fn release(&self) {
        self.standby.lock().unwrap_or_else(PoisonError::into_inner).take();
    }

    /// Close every browser and wait until its profile is erased.
    pub fn shut_down(&self) {
        self.release();
        let sessions = std::mem::take(&mut *self.sessions.lock().unwrap_or_else(PoisonError::into_inner));
        for session in sessions {
            let _ = session.join();
        }
    }

    /// Open the page and report its media.
    ///
    /// # Errors
    /// `VerificationRequired` when the page shows no usable video.
    pub fn resolve(&self, link: &str) -> Result<ResolvedPage> {
        self.guard.check(link)?;
        let standby = self.standby.lock().unwrap_or_else(PoisonError::into_inner).take();
        let standby = standby.unwrap_or_else(|| self.launch());
        let _ = standby.address.send(link.into());
        let report = standby.report.recv()
            .unwrap_or_else(|_| Err(verification("The browser connection failed. Run --diagnose from a terminal. [BROWSER_CONNECTION]")))?;
        self.digest(link, report)
    }

    fn digest(&self, link: &str, report: PageReport) -> Result<ResolvedPage> {
        let page_url = if report.page_url.is_empty() { link.to_owned() } else { report.page_url };
        self.guard.check(&page_url)?;
        // A blob: player streams from a playlist. Loose files seen beside it are
        // usually previews, so playlists come first and the visible file next.
        let mut links: Vec<String> = Vec::new();
        for item in std::iter::once(&report.current_source).chain(&report.media) {
            if (item.starts_with("http://") || item.starts_with("https://")) && !links.contains(item) {
                links.push(item.clone());
            }
        }
        links.sort_by_key(|item| {
            if report.manifests.contains(item) || is_manifest(item) { 0 } else if *item == report.current_source { 1 } else { 2 }
        });
        links.retain(|item| self.guard.parse(item).is_ok());
        let Some(first) = links.first() else {
            return Err(verification("The page did not expose a downloadable video. It may require sign-in, \
                an interactive check, or use a protected player. [NO_MEDIA]"));
        };
        // Page metadata describes the main element, not a clip beside it.
        let describes = *first == report.current_source || report.current_source.starts_with("blob:");
        let hosts: Vec<String> = std::iter::once(&page_url).chain(&links)
            .filter_map(|item| Url::parse(item).ok()?.host_str().map(str::to_owned)).collect();
        let cookies = report.cookies.into_iter()
            .filter(|cookie| hosts.iter().any(|host| cookie.belongs_to(host))).collect();
        let title = report.title.trim();
        Ok(ResolvedPage {
            title: if title.is_empty() { "Video".into() } else { title.into() },
            user_agent: if report.user_agent.is_empty() { USER_AGENT.into() } else { report.user_agent },
            duration: report.duration.filter(|value| describes && *value > 0.0),
            height: report.height.filter(|value| describes && *value > 0),
            candidates: links.into_iter().map(|item| {
                let headers = report.headers.get(&item).cloned().unwrap_or_default();
                (item, headers)
            }).collect(),
            covers: report.covers, cookies, page_url,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cookies_keep_their_exact_scope() {
        let page = Url::parse("https://cdn.example.com/v/a.ts").unwrap();
        let sent = json!({"name": "a", "value": {"type": "string", "value": "1"}});
        let cookie = BrowserCookie::read(&sent, Some(&page)).unwrap();
        assert_eq!(cookie.header(), "a=1; Path=/; Secure");
        assert!(cookie.belongs_to("cdn.example.com") && !cookie.belongs_to("example.com"));
        let shared = json!({"name": "b", "value": {"type": "string", "value": "2"}, "domain": ".example.com", "path": "/v", "secure": false});
        let cookie = BrowserCookie::read(&shared, None).unwrap();
        assert_eq!(cookie.header(), "b=2; Domain=.example.com; Path=/v");
        assert!(cookie.belongs_to("cdn.example.com") && !cookie.belongs_to("badexample.com"));
        assert_eq!(cookie.scope().unwrap().as_str(), "http://example.com/v");
    }

    #[test]
    fn playlists_come_before_loose_clips() {
        let resolver = BrowserResolver::new(Arc::new(NetworkGuard::for_fixture(80)));
        // Port 80 is implied, so the fixture guard cannot match these links.
        let report = PageReport { media: vec!["http://127.0.0.1/clip.mp4".into()], ..Default::default() };
        assert_eq!(resolver.digest("http://127.0.0.1/", report).unwrap_err().code, ErrorCode::InvalidLink);

        let resolver = BrowserResolver::new(Arc::new(NetworkGuard::for_fixture(8123)));
        let base = "http://127.0.0.1:8123";
        let report = PageReport {
            current_source: "blob:http://127.0.0.1:8123/x".into(), duration: Some(4200.0),
            media: vec![format!("{base}/clip.mp4"), format!("{base}/film/master.m3u8"), "http://10.0.0.1/x.mp4".into()],
            ..Default::default()
        };
        let page = resolver.digest(&format!("{base}/watch"), report).unwrap();
        let links: Vec<_> = page.candidates.iter().map(|(link, _)| link.as_str()).collect();
        assert_eq!(links, [format!("{base}/film/master.m3u8"), format!("{base}/clip.mp4")]);
        assert_eq!(page.duration, Some(4200.0));
        assert_eq!(page.title, "Video");
    }
}
