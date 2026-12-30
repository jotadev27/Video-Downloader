//! Accept only public, unlisted hosts and remember exactly where they live.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use url::{Host, Url};

use super::SiteGuard;
use crate::domain::links::{is_public, public_url};
use crate::domain::{AppError, ErrorCode, Result};

const ADDRESS_LIFETIME: Duration = Duration::from_secs(60);
const MAX_REMEMBERED: usize = 1024;

type Addresses = Arc<[SocketAddr]>;

/// Checks a destination and returns the only addresses that may be contacted.
///
/// Connections go to the returned addresses, so a host cannot pass the check
/// with one address and then answer with another.
pub struct NetworkGuard {
    sites: Arc<SiteGuard>,
    accepted: Mutex<HashMap<String, (Instant, Addresses)>>,
    /// The self-test serves its own page. Everything else stays blocked for it.
    fixture_port: Option<u16>,
}

impl NetworkGuard {
    pub fn new(sites: Arc<SiteGuard>) -> Self {
        Self { sites, accepted: Mutex::default(), fixture_port: None }
    }

    /// A guard that accepts one local port and nothing else.
    pub fn for_fixture(port: u16) -> Self {
        let sites = Arc::new(SiteGuard::with_cache(Default::default()));
        Self { sites, accepted: Mutex::default(), fixture_port: Some(port) }
    }

    pub fn sites(&self) -> &Arc<SiteGuard> {
        &self.sites
    }

    pub fn is_fixture(&self) -> bool {
        self.fixture_port.is_some()
    }

    /// Validate the text of a link without contacting anything.
    ///
    /// # Errors
    /// `InvalidLink` with the explanation to show.
    pub fn parse(&self, link: &str) -> Result<Url> {
        if let Some(port) = self.fixture_port {
            let url = Url::parse(link).ok().filter(|url| {
                url.scheme() == "http" && url.host_str() == Some("127.0.0.1") && url.port() == Some(port)
            });
            return url.ok_or_else(|| AppError::new(ErrorCode::InvalidLink, "Only the local fixture is allowed."));
        }
        public_url(link).map_err(|message| AppError::new(ErrorCode::InvalidLink, message))
    }

    /// Fully check a link, including where its host resolves. Blocks briefly.
    ///
    /// # Errors
    /// Explains why the link may not be opened.
    pub fn check(&self, link: &str) -> Result<Url> {
        let url = self.parse(link)?;
        let port = url.port_or_known_default().unwrap_or(443);
        self.addresses(url.host_str().unwrap_or_default(), port)?;
        Ok(url)
    }

    /// Resolve a host to the addresses that may be contacted. Blocks briefly.
    ///
    /// # Errors
    /// Fails for listed, unknown and private destinations.
    pub fn addresses(&self, host: &str, port: u16) -> Result<Addresses> {
        if let Some(allowed) = self.fixture_port {
            return if host == "127.0.0.1" && port == allowed {
                Ok([SocketAddr::from((Ipv4Addr::LOCALHOST, port))].into())
            } else {
                Err(AppError::new(ErrorCode::InvalidLink, "Only the local fixture is allowed."))
            };
        }
        self.sites.ensure_allowed(host)?;
        let key = host.to_ascii_lowercase();
        if let Some((until, addresses)) = self.lock().get(&key) && *until > Instant::now() {
            return Ok(with_port(addresses, port));
        }
        let addresses = resolve(host, port)?;
        if addresses.iter().any(|address| !is_public(address.ip())) {
            return Err(AppError::new(ErrorCode::InvalidLink,
                "Links that resolve to private or local networks are not accepted."));
        }
        // Remember accepted hosts only, so a rejection is always checked again.
        let mut accepted = self.lock();
        if accepted.len() >= MAX_REMEMBERED {
            accepted.clear();
        }
        accepted.insert(key, (Instant::now() + ADDRESS_LIFETIME, addresses.clone()));
        Ok(addresses)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, (Instant, Addresses)>> {
        self.accepted.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn with_port(addresses: &[SocketAddr], port: u16) -> Addresses {
    addresses.iter().map(|address| SocketAddr::new(address.ip(), port)).collect()
}

fn resolve(host: &str, port: u16) -> Result<Addresses> {
    let literal = match Host::parse(host) {
        Ok(Host::Ipv4(address)) => Some(IpAddr::V4(address)),
        Ok(Host::Ipv6(address)) => Some(IpAddr::V6(address)),
        _ => None,
    };
    if let Some(address) = literal {
        return Ok([SocketAddr::new(address, port)].into());
    }
    let found: Vec<SocketAddr> = (host, port).to_socket_addrs().map(Iterator::collect).unwrap_or_default();
    if found.is_empty() {
        return Err(AppError::new(ErrorCode::Network,
            "The source host could not be resolved. Check the address and connection."));
    }
    Ok(found.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_private_addresses_never_resolve() {
        let list = (0..60).map(|n| format!("blocked-{n}.example\n")).collect::<String>();
        let sites = SiteGuard::with_list(format!("# Title: HaGeZi's Threat Intelligence Feeds\n{list}")).unwrap();
        let guard = NetworkGuard::new(Arc::new(sites));
        for host in ["127.0.0.1", "[::1]", "10.1.2.3", "localhost", "2130706433"] {
            assert_eq!(guard.addresses(host, 80).unwrap_err().code, ErrorCode::InvalidLink, "{host}");
        }
        assert_eq!(guard.addresses("a.blocked-1.example", 80).unwrap_err().code, ErrorCode::SiteBlocked);
        assert_eq!(guard.addresses("1.1.1.1", 443).unwrap()[0].to_string(), "1.1.1.1:443");
        assert!(guard.check("http://127.0.0.1/").is_err());
    }

    #[test]
    fn fixture_guard_accepts_one_port_only() {
        let guard = NetworkGuard::for_fixture(4000);
        assert!(guard.check("http://127.0.0.1:4000/a").is_ok());
        for link in ["http://127.0.0.1:4001/", "https://example.com/", "http://localhost:4000/"] {
            assert!(guard.check(link).is_err());
        }
    }
}
