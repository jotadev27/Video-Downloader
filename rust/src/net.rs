//! One guarded HTTP client for pages, playlists, covers and media.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use reqwest::cookie::Jar;
use reqwest::dns::{Name, Resolve, Resolving};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, LOCATION};
use reqwest::{Client, Proxy, Response, redirect};
use url::Url;

use crate::domain::{AppError, ErrorCode};
use crate::guard::NetworkGuard;

/// Parallel transfers. Each one keeps its own connection open.
pub const CONNECTIONS: usize = 16;
const MAX_REDIRECTS: usize = 5;
const BUSY_ATTEMPTS: u32 = 4;

pub const USER_AGENT: &str = if cfg!(windows) {
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:144.0) Gecko/20100101 Firefox/144.0"
} else {
    "Mozilla/5.0 (X11; Linux x86_64; rv:144.0) Gecko/20100101 Firefox/144.0"
};

/// Request headers in sending order.
pub type Headers = Vec<(String, String)>;

/// Why a request produced no usable answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The guard refused the destination, or the user cancelled.
    App(AppError),
    /// The server answered with an error status.
    Status(u16),
    /// The connection failed or broke.
    Transport,
}

impl From<AppError> for Failure {
    fn from(error: AppError) -> Self {
        Self::App(error)
    }
}

impl Failure {
    /// True when the server does not accept this client or this address.
    pub fn is_rejection(&self) -> bool {
        matches!(self, Self::Status(401 | 403 | 406 | 410 | 451))
    }

    pub fn into_app(self) -> AppError {
        match self {
            Self::App(error) => error,
            Self::Status(401) => AppError::new(ErrorCode::AccessRequired,
                "The server rejected this video session or requires sign-in. Inspect the link again. \
                 An account may be required for private videos."),
            Self::Status(403 | 406 | 410 | 451) => AppError::new(ErrorCode::VerificationRequired,
                "This source is unsupported or requires browser verification. \
                 VideoDownloader does not bypass site protection."),
            Self::Status(404) => AppError::new(ErrorCode::NotFound, "The video could not be found or is unavailable."),
            Self::Status(_) | Self::Transport => AppError::new(ErrorCode::Network,
                "The source could not be reached. Check the connection or proxy and try again."),
        }
    }
}

/// Resolves names through the guard, so only checked addresses are contacted.
struct GuardedNames(Arc<NetworkGuard>);

impl Resolve for GuardedNames {
    fn resolve(&self, name: Name) -> Resolving {
        let guard = Arc::clone(&self.0);
        Box::pin(async move {
            let found = tokio::task::spawn_blocking(move || guard.addresses(name.as_str(), 0)).await??;
            Ok(Box::new(found.iter().copied().collect::<Vec<_>>().into_iter()) as Box<dyn Iterator<Item = SocketAddr> + Send>)
        })
    }
}

/// A session that shares cookies but keeps one connection per lane.
#[derive(Clone)]
pub struct WebClient {
    lanes: Arc<[Client]>,
    cookies: Arc<Jar>,
    guard: Arc<NetworkGuard>,
}

impl WebClient {
    /// # Errors
    /// Fails when the proxy address cannot be used.
    pub fn new(guard: Arc<NetworkGuard>, proxy: Option<&str>) -> Result<Self, AppError> {
        let cookies = Arc::new(Jar::default());
        let build = || {
            let mut builder = Client::builder()
                .user_agent(USER_AGENT)
                .cookie_provider(Arc::clone(&cookies))
                .redirect(redirect::Policy::none())
                .connect_timeout(Duration::from_secs(12))
                .read_timeout(Duration::from_secs(20))
                .pool_max_idle_per_host(2)
                .http2_adaptive_window(true);
            builder = match proxy {
                Some(address) => builder.proxy(Proxy::all(address)?),
                None => builder.no_proxy().dns_resolver(Arc::new(GuardedNames(Arc::clone(&guard)))),
            };
            builder.build()
        };
        let lanes: Result<Vec<_>, reqwest::Error> = (0..CONNECTIONS).map(|_| build()).collect();
        let lanes = lanes.map_err(|_| AppError::new(ErrorCode::Network, "The proxy address could not be used."))?;
        Ok(Self { lanes: lanes.into(), cookies, guard })
    }

    /// Add a cookie in `Set-Cookie` form that belongs to `url`.
    pub fn add_cookie(&self, cookie: &str, url: &Url) {
        self.cookies.add_cookie_str(cookie, url);
    }

    async fn check(&self, link: &str) -> Result<Url, AppError> {
        let (guard, link) = (Arc::clone(&self.guard), link.to_owned());
        tokio::task::spawn_blocking(move || guard.check(&link)).await
            .unwrap_or_else(|_| Err(AppError::new(ErrorCode::Network, "The address check was interrupted.")))
    }

    /// Open an address, checking every redirect before following it.
    ///
    /// # Errors
    /// Returns a `Failure` for any answer other than success.
    pub async fn open(&self, lane: usize, link: &str, headers: &Headers) -> Result<Response, Failure> {
        let mut attempt = 0;
        loop {
            let failure = match self.follow(lane, link, headers).await {
                Ok(response) if response.status().is_success() => return Ok(response),
                Ok(response) => Failure::Status(response.status().as_u16()),
                Err(failure) => failure,
            };
            attempt += 1;
            // A server that limits parallel requests needs a short pause.
            let busy = matches!(failure, Failure::Status(429 | 502 | 503 | 504) | Failure::Transport);
            if !busy || attempt == BUSY_ATTEMPTS {
                return Err(failure);
            }
            tokio::time::sleep(Duration::from_millis(250 << attempt)).await;
        }
    }

    async fn follow(&self, lane: usize, link: &str, headers: &Headers) -> Result<Response, Failure> {
        let mut url = self.check(link).await?;
        let mut fields = header_map(headers);
        for _ in 0..=MAX_REDIRECTS {
            let client = &self.lanes[lane % self.lanes.len()];
            let response = client.get(url.clone()).headers(fields.clone()).send().await.map_err(transport)?;
            if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
                return Ok(response);
            }
            let Some(target) = response.headers().get(LOCATION).and_then(|value| value.to_str().ok()) else {
                return Ok(response);
            };
            let target = url.join(target).map_err(|_| Failure::Transport)?;
            let target = self.check(target.as_str()).await?;
            if target.origin() != url.origin() {
                for name in ["authorization", "cookie", "proxy-authorization"] {
                    fields.remove(name);
                }
            }
            url = target;
        }
        Err(AppError::new(ErrorCode::Network, "The source redirected too many times.").into())
    }

    /// Read a small body, cut at `limit` bytes.
    ///
    /// # Errors
    /// Same as [`WebClient::open`].
    pub async fn read(&self, lane: usize, link: &str, headers: &Headers, limit: usize) -> Result<Body, Failure> {
        for _ in 1..BUSY_ATTEMPTS {
            let response = self.open(lane, link, headers).await?;
            // Only an answer that broke half way is worth asking for again.
            match Self::collect(response, limit).await {
                Err(Failure::Transport) => {}
                result => return result,
            }
        }
        Err(Failure::Transport)
    }

    async fn collect(response: Response, limit: usize) -> Result<Body, Failure> {
        let total = response.headers().get("content-range")
            .and_then(|value| value.to_str().ok()?.rsplit_once('/')?.1.parse().ok())
            .or_else(|| response.content_length());
        let url = response.url().to_string();
        Ok(Body { bytes: read_limited(response, limit).await?, url, total })
    }
}

/// A bounded answer.
pub struct Body {
    pub bytes: Vec<u8>,
    /// Address after redirects.
    pub url: String,
    /// Complete size, even when only a part was requested.
    pub total: Option<u64>,
}

async fn read_limited(mut response: Response, limit: usize) -> Result<Vec<u8>, Failure> {
    let mut bytes = Vec::new();
    while bytes.len() < limit {
        let Some(chunk) = response.chunk().await.map_err(|_| Failure::Transport)? else { break };
        bytes.extend_from_slice(&chunk[..chunk.len().min(limit - bytes.len())]);
    }
    Ok(bytes)
}

/// Recover the guard's explanation from a failed name lookup.
fn transport(error: reqwest::Error) -> Failure {
    let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(&error);
    while let Some(current) = cause {
        if let Some(refusal) = current.downcast_ref::<AppError>() {
            return Failure::App(refusal.clone());
        }
        cause = current.source();
    }
    Failure::Transport
}

fn header_map(headers: &Headers) -> HeaderMap {
    headers.iter()
        .filter_map(|(name, value)| Some((
            HeaderName::from_bytes(name.as_bytes()).ok()?,
            HeaderValue::from_str(value).ok()?,
        )))
        .collect()
}

/// Download one fixed public address that does not depend on what the user visits.
pub async fn fetch_fixed(link: &str, proxy: Option<&str>, limit: usize, time: Duration) -> Option<Vec<u8>> {
    let mut builder = Client::builder().redirect(redirect::Policy::none()).timeout(time);
    builder = match proxy {
        Some(address) => builder.proxy(Proxy::all(address).ok()?),
        None => builder.no_proxy(),
    };
    let response = builder.build().ok()?.get(link).send().await.ok()?;
    if response.status() != 200 {
        return None;
    }
    let bytes = read_limited(response, limit + 1).await.ok()?;
    (bytes.len() <= limit).then_some(bytes)
}
