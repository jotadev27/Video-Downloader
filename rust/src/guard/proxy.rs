//! A local proxy that lets yt-dlp reach only checked public addresses.
//!
//! yt-dlp follows redirects and opens new hosts on its own. Every one of those
//! connections arrives here first and is made to an address the guard accepted.

use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, copy_bidirectional};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use url::Url;

use super::NetworkGuard;
use crate::domain::AppError;
use crate::runtime;

const MAX_HEADER_BYTES: usize = 64 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(12);

trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

struct Shared {
    guard: Arc<NetworkGuard>,
    upstream: Option<Url>,
    refusal: Mutex<Option<AppError>>,
}

/// Runs until dropped.
pub struct FilterProxy {
    address: SocketAddr,
    shared: Arc<Shared>,
    task: JoinHandle<()>,
}

impl Drop for FilterProxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FilterProxy {
    /// Start listening on a random local port.
    ///
    /// # Errors
    /// Fails when the system refuses a local port.
    pub fn start(guard: Arc<NetworkGuard>, upstream: Option<&str>) -> io::Result<Self> {
        let upstream = upstream.map(Url::parse).transpose().map_err(io::Error::other)?;
        let shared = Arc::new(Shared { guard, upstream, refusal: Mutex::default() });
        let listener = runtime::network().block_on(TcpListener::bind(("127.0.0.1", 0)))?;
        let address = listener.local_addr()?;
        let accepting = Arc::clone(&shared);
        let task = runtime::network().spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let shared = Arc::clone(&accepting);
                tokio::spawn(async move { serve(client, &shared).await });
            }
        });
        Ok(Self { address, shared, task })
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.address)
    }

    /// The first destination that was refused, if any.
    pub fn refusal(&self) -> Option<AppError> {
        self.shared.refusal.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

/// Where a request wants to go and what must be forwarded first.
struct Destination {
    host: String,
    port: u16,
    /// None for CONNECT tunnels.
    forwarded_head: Option<Vec<u8>>,
}

fn parse_head(head: &[u8]) -> Option<Destination> {
    let text = std::str::from_utf8(head).ok()?;
    let (request, fields) = text.split_once("\r\n")?;
    let mut parts = request.split(' ');
    let (method, target, version) = (parts.next()?, parts.next()?, parts.next()?);
    if method == "CONNECT" {
        let (host, port) = target.rsplit_once(':')?;
        return Some(Destination { host: host.into(), port: port.parse().ok()?, forwarded_head: None });
    }
    // A page cannot use this port by accident: only absolute addresses are served.
    let url = Url::parse(target).ok().filter(|url| url.scheme() == "http")?;
    let mut path = url.path().to_owned();
    if let Some(query) = url.query() {
        path = format!("{path}?{query}");
    }
    let mut forwarded = format!("{method} {path} {version}\r\n");
    for line in fields.split("\r\n").filter(|line| !line.is_empty()) {
        let name = line.split(':').next().unwrap_or_default().to_ascii_lowercase();
        if !matches!(name.as_str(), "proxy-connection" | "connection" | "proxy-authorization") {
            forwarded += line;
            forwarded += "\r\n";
        }
    }
    forwarded += "Connection: close\r\n\r\n";
    Some(Destination {
        host: url.host_str()?.into(), port: url.port_or_known_default()?, forwarded_head: Some(forwarded.into_bytes()),
    })
}

async fn serve(mut client: TcpStream, shared: &Arc<Shared>) {
    let _ = client.set_nodelay(true);
    let Ok(Some((head, extra))) = timeout(Duration::from_secs(30), read_head(&mut client)).await else { return };
    let Some(destination) = parse_head(&head) else {
        let _ = client.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
        return;
    };
    let (guard, host, port) = (Arc::clone(&shared.guard), destination.host.clone(), destination.port);
    let checked = tokio::task::spawn_blocking(move || guard.addresses(&host, port)).await;
    let addresses = match checked {
        Ok(Ok(addresses)) => addresses,
        Ok(Err(error)) => {
            shared.refusal.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert(error);
            let _ = client.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
            return;
        }
        Err(_) => return,
    };
    let connected = timeout(CONNECT_TIMEOUT, connect(shared, &destination, &addresses)).await;
    let Ok(Ok(mut server)) = connected else {
        let _ = client.write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
        return;
    };
    let ready = match &destination.forwarded_head {
        Some(head) => server.write_all(head).await,
        None => client.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await,
    };
    if ready.is_err() || server.write_all(&extra).await.is_err() {
        return;
    }
    if destination.forwarded_head.is_some() && forward_answer_head(&mut client, &mut server).await.is_none() {
        return;
    }
    let _ = copy_bidirectional(&mut client, &mut server).await;
}

/// Announce the end of the connection even if the server keeps it open.
///
/// Every plain request then arrives on a new connection and is checked.
async fn forward_answer_head(client: &mut TcpStream, server: &mut Box<dyn Stream>) -> Option<()> {
    let (head, extra) = timeout(Duration::from_secs(60), read_head(server)).await.ok()??;
    let mut answer = Vec::with_capacity(head.len() + extra.len() + 32);
    for line in head.split_inclusive(|byte| *byte == b'\n') {
        let name = line.split(|byte| *byte == b':').next()?.to_ascii_lowercase();
        if !matches!(name.as_slice(), b"connection" | b"keep-alive" | b"\r\n") {
            answer.extend_from_slice(line);
        }
    }
    answer.extend_from_slice(b"Connection: close\r\n\r\n");
    answer.extend(extra);
    client.write_all(&answer).await.ok()
}

/// Read up to the blank line; anything after it belongs to the destination.
async fn read_head(stream: &mut (impl AsyncRead + Unpin)) -> Option<(Vec<u8>, Vec<u8>)> {
    let mut data = Vec::with_capacity(2048);
    loop {
        if let Some(end) = data.windows(4).position(|window| window == b"\r\n\r\n") {
            let extra = data.split_off(end + 4);
            return Some((data, extra));
        }
        if data.len() > MAX_HEADER_BYTES || stream.read_buf(&mut data).await.ok()? == 0 {
            return None;
        }
    }
}

async fn connect(shared: &Shared, to: &Destination, addresses: &[SocketAddr]) -> io::Result<Box<dyn Stream>> {
    let Some(proxy) = &shared.upstream else {
        let stream = TcpStream::connect(addresses).await?;
        stream.set_nodelay(true)?;
        return Ok(Box::new(stream));
    };
    let host = proxy.host_str().ok_or(io::ErrorKind::InvalidInput)?.trim_matches(['[', ']']);
    let default_port = match proxy.scheme() { "http" => 80, "https" => 443, _ => 1080 };
    let stream = TcpStream::connect((host, proxy.port().unwrap_or(default_port))).await?;
    let decode = |text: &str| url::form_urlencoded::parse(format!("v={}", text.replace('+', "%2B")).as_bytes())
        .next().map(|(_, value)| value.into_owned()).unwrap_or_default();
    let (user, password) = (decode(proxy.username()), decode(proxy.password().unwrap_or_default()));
    let target = (to.host.trim_matches(['[', ']']), to.port);
    match proxy.scheme() {
        "socks4" => {
            let address = addresses.iter().find(|address| address.is_ipv4()).copied().ok_or(io::ErrorKind::Unsupported)?;
            let stream = tokio_socks::tcp::Socks4Stream::connect_with_socket(stream, address).await;
            Ok(Box::new(stream.map_err(io::Error::other)?))
        }
        "socks5" if user.is_empty() => {
            let stream = tokio_socks::tcp::Socks5Stream::connect_with_socket(stream, addresses[0]).await;
            Ok(Box::new(stream.map_err(io::Error::other)?))
        }
        "socks5h" if user.is_empty() => {
            let stream = tokio_socks::tcp::Socks5Stream::connect_with_socket(stream, target).await;
            Ok(Box::new(stream.map_err(io::Error::other)?))
        }
        "socks5" | "socks5h" => {
            let stream = tokio_socks::tcp::Socks5Stream::connect_with_password_and_socket(
                stream, target, &user, &password).await;
            Ok(Box::new(stream.map_err(io::Error::other)?))
        }
        "https" => {
            use rustls_platform_verifier::ConfigVerifierExt;
            let config = tokio_rustls::rustls::ClientConfig::with_platform_verifier().map_err(io::Error::other)?;
            let name = host.to_owned().try_into().map_err(io::Error::other)?;
            let stream = tokio_rustls::TlsConnector::from(Arc::new(config)).connect(name, stream).await?;
            tunnel(Box::new(stream), to, &user, &password).await
        }
        _ => tunnel(Box::new(stream), to, &user, &password).await,
    }
}

/// Ask an HTTP proxy for a tunnel to the destination.
async fn tunnel(mut stream: Box<dyn Stream>, to: &Destination, user: &str, password: &str) -> io::Result<Box<dyn Stream>> {
    let authority = format!("{}:{}", to.host, to.port);
    let mut request = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
    if !user.is_empty() {
        request += &format!("Proxy-Authorization: Basic {}\r\n", base64(format!("{user}:{password}").as_bytes()));
    }
    stream.write_all((request + "\r\n").as_bytes()).await?;
    let (head, _) = read_head(&mut stream).await.ok_or(io::ErrorKind::UnexpectedEof)?;
    if head.starts_with(b"HTTP/1.1 200") || head.starts_with(b"HTTP/1.0 200") {
        Ok(stream)
    } else {
        Err(io::ErrorKind::ConnectionRefused.into())
    }
}

fn base64(data: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::new();
    for chunk in data.chunks(3) {
        let bits = chunk.iter().fold(0u32, |bits, byte| bits << 8 | u32::from(*byte)) << (8 * (3 - chunk.len()));
        for position in 0..4 {
            let digit = DIGITS[(bits >> (18 - 6 * position)) as usize & 63];
            text.push(if position <= chunk.len() { digit as char } else { '=' });
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn base64_matches_known_values() {
        for (plain, encoded) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("user:pass", "dXNlcjpwYXNz")] {
            assert_eq!(base64(plain.as_bytes()), encoded);
        }
    }

    #[test]
    fn plain_requests_are_rewritten_for_the_server() {
        let head = b"GET http://example.com:8080/a?b=1 HTTP/1.1\r\nHost: example.com:8080\r\nProxy-Connection: keep-alive\r\n\r\n";
        let destination = parse_head(head).unwrap();
        assert_eq!((destination.host.as_str(), destination.port), ("example.com", 8080));
        let forwarded = String::from_utf8(destination.forwarded_head.unwrap()).unwrap();
        assert_eq!(forwarded, "GET /a?b=1 HTTP/1.1\r\nHost: example.com:8080\r\nConnection: close\r\n\r\n");
        assert!(parse_head(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").is_none());
    }

    #[test]
    fn private_destinations_are_refused_and_reported() {
        let guard = Arc::new(NetworkGuard::for_fixture(9));
        let proxy = FilterProxy::start(guard, None).unwrap();
        for request in ["CONNECT 10.0.0.1:443 HTTP/1.1\r\n\r\n", "GET http://192.168.0.1/ HTTP/1.1\r\n\r\n"] {
            let mut client = std::net::TcpStream::connect(proxy.address).unwrap();
            client.write_all(request.as_bytes()).unwrap();
            let mut answer = String::new();
            client.read_to_string(&mut answer).unwrap();
            assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");
        }
        assert!(proxy.refusal().is_some());
    }
}
