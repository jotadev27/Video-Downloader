//! Speak WebDriver BiDi with the private Firefox session.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::TcpStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tungstenite::{Message, WebSocket};
use url::Url;

use super::BrowserCookie;
use crate::domain::ErrorCode;
use crate::guard::NetworkGuard;
use crate::net::Headers;

const MANIFEST_TYPES: [&str; 6] = [
    "application/vnd.apple.mpegurl", "application/x-mpegurl", "application/mpegurl", "audio/mpegurl",
    "audio/x-mpegurl", "application/dash+xml",
];
const MAX_TRACKED: usize = 128;

/// Why a browser command failed. Addresses inside messages are dropped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BidiError {
    /// The document was replaced, usually by a redirect.
    Gone,
    Refused,
    TimedOut,
    Closed,
}

/// A connected session and what it has observed.
pub struct BidiSession {
    socket: WebSocket<TcpStream>,
    identifier: u64,
    guard: Arc<NetworkGuard>,
    pub media: Vec<String>,
    pub manifests: Vec<String>,
    pub cookies: HashMap<String, Vec<BrowserCookie>>,
    pub headers: HashMap<String, Headers>,
}

impl BidiSession {
    pub fn connect(port: u16, guard: Arc<NetworkGuard>) -> Result<Self, BidiError> {
        let stream = TcpStream::connect(("127.0.0.1", port)).map_err(|_| BidiError::Closed)?;
        let _ = stream.set_nodelay(true);
        stream.set_read_timeout(Some(Duration::from_secs(10))).map_err(|_| BidiError::Closed)?;
        let (socket, _) = tungstenite::client(format!("ws://127.0.0.1:{port}/session"), stream)
            .map_err(|_| BidiError::Closed)?;
        Ok(Self {
            socket, identifier: 0, guard, media: Vec::new(), manifests: Vec::new(), cookies: HashMap::new(),
            headers: HashMap::new(),
        })
    }

    fn send(&mut self, method: &str, params: Value) -> Result<u64, BidiError> {
        self.identifier += 1;
        let message = json!({ "id": self.identifier, "method": method, "params": params }).to_string();
        self.socket.send(Message::text(message)).map_err(|_| BidiError::Closed)?;
        Ok(self.identifier)
    }

    /// Wait for the next message, or return None at the deadline.
    fn receive(&mut self, deadline: Instant) -> Result<Option<Value>, BidiError> {
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(None);
            }
            let wait = remaining.max(Duration::from_millis(1));
            self.socket.get_ref().set_read_timeout(Some(wait)).map_err(|_| BidiError::Closed)?;
            match self.socket.read() {
                Ok(Message::Text(text)) => return Ok(serde_json::from_str(&text).ok()),
                Ok(Message::Close(_)) => return Err(BidiError::Closed),
                Ok(_) => {}
                Err(tungstenite::Error::Io(error))
                    if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => return Ok(None),
                Err(_) => return Err(BidiError::Closed),
            }
        }
    }

    pub fn command(&mut self, method: &str, params: Value) -> Result<Value, BidiError> {
        let identifier = self.send(method, params)?;
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let Some(mut answer) = self.receive(deadline)? else {
                if Instant::now() >= deadline {
                    return Err(BidiError::TimedOut);
                }
                continue;
            };
            if answer["type"] == "event" {
                self.observe(&answer)?;
            } else if answer["id"] == identifier {
                return match answer["type"].as_str() {
                    Some("success") => Ok(answer["result"].take()),
                    _ => Err(match answer["error"].as_str() {
                        Some("no such frame" | "no such handle" | "unknown error") => BidiError::Gone,
                        _ => BidiError::Refused,
                    }),
                };
            }
        }
    }

    /// Answer intercepted requests while waiting, instead of stalling the page.
    pub fn pump(&mut self, time: Duration) -> Result<(), BidiError> {
        let deadline = Instant::now() + time;
        while Instant::now() < deadline {
            if let Some(message) = self.receive(deadline)? && message["type"] == "event" {
                self.observe(&message)?;
            }
        }
        Ok(())
    }

    fn observe(&mut self, event: &Value) -> Result<(), BidiError> {
        match event["method"].as_str() {
            Some("network.beforeRequestSent") => self.request_started(&event["params"]),
            Some("network.responseCompleted") => {
                self.response_completed(&event["params"]["response"]);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn request_started(&mut self, params: &Value) -> Result<(), BidiError> {
        let request = &params["request"];
        let link = request["url"].as_str().unwrap_or_default();
        let Some(url) = Url::parse(link).ok().filter(|url| matches!(url.scheme(), "http" | "https")) else {
            return Ok(());
        };
        if params["isBlocked"] == true {
            let refused = self.guard.check(link).is_err_and(|error| {
                matches!(error.code, ErrorCode::SiteBlocked | ErrorCode::InvalidLink | ErrorCode::Network
                    | ErrorCode::ProtectionUnavailable)
            });
            let action = if refused { "network.failRequest" } else { "network.continueRequest" };
            // The acknowledgement carries an unrelated id and is skipped later.
            self.send(action, json!({ "request": request["request"] }))?;
            if refused {
                return Ok(());
            }
        }
        let cookies: Vec<_> = request["cookies"].as_array().into_iter().flatten()
            .filter_map(|cookie| BrowserCookie::read(cookie, Some(&url))).collect();
        if !cookies.is_empty() && self.cookies.len() < MAX_TRACKED {
            self.cookies.insert(link.into(), cookies);
        }
        if self.headers.len() < MAX_TRACKED * 4 {
            let headers = request["headers"].as_array().into_iter().flatten().filter_map(|header| {
                let name = match header["name"].as_str()?.to_ascii_lowercase().as_str() {
                    "referer" => "Referer",
                    "origin" => "Origin",
                    "user-agent" => "User-Agent",
                    _ => return None,
                };
                Some((name.to_owned(), header["value"]["value"].as_str()?.to_owned()))
            });
            self.headers.insert(link.into(), headers.collect());
        }
        Ok(())
    }

    fn response_completed(&mut self, response: &Value) {
        let link = response["url"].as_str().unwrap_or_default();
        let Some(url) = Url::parse(link).ok().filter(|url| matches!(url.scheme(), "http" | "https")) else { return };
        if response["status"].as_u64().unwrap_or(200) >= 400 {
            return;
        }
        let mime = response["mimeType"].as_str().unwrap_or_default().split(';').next().unwrap_or_default()
            .trim().to_ascii_lowercase();
        let path = url.path().to_ascii_lowercase();
        let manifest = MANIFEST_TYPES.contains(&mime.as_str()) || path.ends_with(".m3u8") || path.ends_with(".mpd");
        let file = matches!(mime.as_str(), "video/mp4" | "video/webm") || path.ends_with(".mp4") || path.ends_with(".webm");
        if (manifest || file) && self.media.len() < MAX_TRACKED && !self.media.iter().any(|known| known == link) {
            self.media.push(link.into());
            if manifest {
                self.manifests.push(link.into());
            }
        }
    }

    pub fn end(mut self) {
        let _ = self.send("session.end", json!({}));
        let _ = self.receive(Instant::now() + Duration::from_secs(2));
    }
}
