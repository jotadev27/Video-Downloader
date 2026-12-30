//! Watch a page until its main video is known.

use std::collections::HashMap;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::bidi::{BidiError, BidiSession};
use super::firefox::Firefox;
use super::{BrowserCookie, verification};
use crate::domain::{AppError, PREVIEW_SECONDS, Result};
use crate::guard::NetworkGuard;
use crate::media::probe::is_manifest;
use crate::net::Headers;

const TIMEOUT: Duration = Duration::from_secs(30);
const PAGE_PROBE: &str = include_str!("page_probe.js");

/// Raw observations of one page.
#[derive(Debug, Default)]
pub struct PageReport {
    pub page_url: String,
    pub title: String,
    pub user_agent: String,
    pub current_source: String,
    pub duration: Option<f64>,
    pub height: Option<u32>,
    pub media: Vec<String>,
    pub manifests: Vec<String>,
    pub covers: Vec<String>,
    pub cookies: Vec<BrowserCookie>,
    pub headers: HashMap<String, Headers>,
}

impl From<BidiError> for AppError {
    fn from(error: BidiError) -> Self {
        verification(match error {
            BidiError::Closed => "The browser connection failed. Run --diagnose from a terminal. [BROWSER_CONNECTION]",
            _ => "Firefox stopped responding during page inspection. Retry the link. [BROWSER_CONTROL]",
        })
    }
}

/// Wait for an address, open it and observe the page. None when not needed.
pub(super) fn open_page(browser: &Firefox, guard: &Arc<NetworkGuard>, address: &mpsc::Receiver<String>) -> Result<Option<PageReport>> {
    let mut session = BidiSession::connect(browser.port(), Arc::clone(guard))?;
    session.command("session.new", json!({ "capabilities": {} }))?;
    let tree = session.command("browsingContext.getTree", json!({}))?;
    let context = tree["contexts"][0]["context"].as_str().ok_or(BidiError::Closed)?.to_owned();
    session.command("webExtension.install", json!({
        "extensionData": { "type": "archivePath", "path": browser.extension() },
        "moz:allowPrivateBrowsing": true,
    }))?;
    session.command("session.subscribe", json!({
        "events": ["network.responseCompleted", "network.beforeRequestSent"], "contexts": [context],
    }))?;
    session.command("network.addIntercept", json!({ "phases": ["beforeRequestSent"] }))?;
    let Ok(link) = address.recv() else { return Ok(None) };
    session.command("browsingContext.navigate", json!({ "context": context, "url": link, "wait": "none" }))?;
    let mut page = watch(&mut session, &context)?;

    let stored = session.command("storage.getCookies", json!({
        "partition": { "type": "context", "context": context },
    }))?;
    page.cookies = stored["cookies"].as_array().into_iter().flatten()
        .filter_map(|cookie| BrowserCookie::read(cookie, None)).collect();
    // Firefox may omit private-window cookies from that list. Add those it
    // actually sent with the detected media requests.
    for link in std::iter::once(&page.current_source).chain(&page.media) {
        page.cookies.extend(session.cookies.get(link).cloned().unwrap_or_default());
    }
    page.headers = std::mem::take(&mut session.headers);
    session.end();
    Ok(Some(page))
}

/// What one look at every frame of the page showed.
#[derive(Default)]
struct Glance {
    /// The main player exists but has no source yet.
    pending: bool,
    videos: u64,
}

fn watch(session: &mut BidiSession, context: &str) -> std::result::Result<PageReport, BidiError> {
    let deadline = Instant::now() + TIMEOUT;
    let mut page = PageReport::default();
    let mut largest = 0.0;
    let mut detected_at: Option<Instant> = None;
    let (mut posters, mut covers) = (Vec::new(), Vec::new());
    while Instant::now() < deadline {
        match look(session, context, &mut page, &mut largest, &mut posters, &mut covers) {
            Ok(glance) => {
                append_new(&mut page.media, &session.media);
                page.manifests = page.media.iter()
                    .filter(|link| session.manifests.contains(link) || is_manifest(link)).cloned().collect();
                if !page.media.is_empty() || page.current_source.starts_with("http") {
                    let since = *detected_at.get_or_insert_with(Instant::now);
                    if since.elapsed() >= settle_time(&page, &glance) {
                        break;
                    }
                }
            }
            Err(BidiError::Gone) => {}
            Err(error) => return Err(error),
        }
        session.pump(Duration::from_millis(250))?;
    }
    // The player's own poster describes the video best, then the page metadata.
    append_new(&mut posters, &covers);
    posters.truncate(6);
    page.covers = posters;
    Ok(page)
}

fn look(
    session: &mut BidiSession, context: &str, page: &mut PageReport, largest: &mut f64,
    posters: &mut Vec<String>, covers: &mut Vec<String>,
) -> std::result::Result<Glance, BidiError> {
    let mut tree = session.command("browsingContext.getTree", json!({ "root": context }))?;
    let mut frames = match tree["contexts"].take() {
        Value::Array(frames) => frames,
        _ => Vec::new(),
    };
    let mut glance = Glance::default();
    while let Some(mut frame) = frames.pop() {
        if let Value::Array(children) = frame["children"].take() {
            frames.extend(children);
        }
        let answer = match session.command("script.evaluate", json!({
            "expression": PAGE_PROBE, "target": { "context": frame["context"] }, "awaitPromise": false,
        })) {
            // A redirect replaced this document; look at the next one.
            Err(BidiError::Gone) => continue,
            answer => answer?,
        };
        let Some(probe) = answer["result"]["value"].as_str().and_then(|text| serde_json::from_str::<Value>(text).ok()) else {
            continue;
        };
        let text = |name: &str| probe[name].as_str().unwrap_or_default().to_owned();
        let list = |name: &str| -> Vec<String> {
            probe[name].as_array().into_iter().flatten().filter_map(|item| item.as_str().map(str::to_owned)).collect()
        };
        if frame["context"] == context {
            (page.title, page.page_url, page.user_agent) = (text("title"), text("page"), text("userAgent"));
            append_new(covers, &list("covers"));
        }
        glance.pending |= probe["pending"] == true;
        glance.videos += probe["count"].as_u64().unwrap_or(0);
        // Advertisement frames hold small players. Keep the largest.
        let area = probe["area"].as_f64().unwrap_or(0.0);
        if !text("currentSrc").is_empty() && area >= *largest {
            *largest = area;
            page.current_source = text("currentSrc");
            page.duration = probe["duration"].as_f64().filter(|value| *value > 0.0);
            page.height = probe["videoHeight"].as_u64().and_then(|value| value.try_into().ok()).filter(|value| *value > 0);
        }
        append_new(posters, &list("posters"));
        append_new(&mut page.media, &list("media"));
    }
    Ok(glance)
}

fn append_new(list: &mut Vec<String>, items: &[String]) {
    for item in items {
        if !list.contains(item) {
            list.push(item.clone());
        }
    }
}

/// How long after the first media request the main video may still appear.
fn settle_time(page: &PageReport, glance: &Glance) -> Duration {
    Duration::from_millis(if !page.manifests.is_empty() {
        // A long duration confirms that the main player loaded its playlist.
        if page.duration.is_some_and(|duration| duration > PREVIEW_SECONDS) { 500 } else { 3000 }
    } else if page.current_source.starts_with("blob:") || glance.pending {
        10_000 // The player exists, but its playlist has not been requested yet.
    } else if glance.videos == 1 && page.height.is_some() {
        500
    } else {
        3000
    })
}
