//! Turn a link into its main video.

use std::sync::Arc;

use serde_json::Value;
use url::Url;

use super::formats::{Format, collect_qualities, from_master, read_cookies};
use super::ytdlp::YtDlp;
use super::{Session, VideoEngine, njav, session_name};
use crate::browser::ResolvedPage;
use crate::domain::{AppError, ErrorCode, PREVIEW_SECONDS, Result, VideoInfo, VideoQuality};
use crate::download::Source;
use crate::media::probe::{MediaProbe, is_manifest, probe_media, select_main_media};
use crate::net::{Headers, USER_AGENT, WebClient};
use crate::runtime::network;
use tokio_util::sync::CancellationToken;

/// Addresses with these endings are the video itself, not a page about it.
const MEDIA_ENDINGS: [&str; 6] = [".m3u8", ".mpd", ".mp4", ".webm", ".mkv", ".mov"];

pub(super) struct Inspection<'a> {
    pub engine: &'a VideoEngine,
    pub link: &'a str,
    pub proxy: Option<&'a str>,
    pub cancel: &'a CancellationToken,
}

type Found = (VideoInfo, Session);

fn text(value: &Value) -> Option<String> {
    let text = value.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn seconds(value: &Value) -> f64 {
    value.as_f64().unwrap_or(0.0).max(0.0)
}

/// Streams of one yt-dlp result. A single stream is the result itself.
fn formats_of(entry: &Value) -> Vec<Format> {
    match entry["formats"].as_array() {
        Some(list) => list.iter().filter_map(Format::read).collect(),
        None => Format::read(entry).into_iter().collect(),
    }
}

/// Addresses of an entry's media, one per playlist or file.
fn media_of(entry: &Value) -> impl Iterator<Item = (&str, &Value)> {
    let own = std::slice::from_ref(entry);
    entry["formats"].as_array().map_or(own, Vec::as_slice).iter()
        .filter_map(|format| Some((format["manifest_url"].as_str().or(format["url"].as_str())?, format)))
}

impl Inspection<'_> {
    pub fn run(&self) -> Result<Found> {
        let client = WebClient::new(Arc::clone(&self.engine.guard), self.proxy)?;
        let url = self.engine.guard.parse(self.link)?;
        if njav::supports(&url) {
            if let Some(found) = self.packed_player(&client) {
                return Ok(found);
            }
        } else if self.is_media(&url) && let Some(found) = self.direct_media(&client, &url) {
            return Ok(found);
        }
        self.stop_if_cancelled()?;
        let extracted = self.ytdlp().extract(self.link, &Headers::new(), &|site| {
            // Most unknown pages need a browser, which takes seconds to start.
            if site == "generic" && self.proxy.is_none() && !self.is_media(&url) {
                self.engine.browser.prepare();
            }
        });
        let raw = match extracted {
            Ok(raw) => raw,
            Err(error) if error.code == ErrorCode::VerificationRequired => {
                return self.read_page(&client, self.open_page()?, None);
            }
            Err(error) => return Err(error),
        };
        self.stop_if_cancelled()?;
        self.read_result(&client, &raw)
    }

    fn ytdlp(&self) -> YtDlp<'_> {
        YtDlp { guard: &self.engine.guard, proxy: self.proxy, cancel: self.cancel }
    }

    fn stop_if_cancelled(&self) -> Result<()> {
        if self.cancel.is_cancelled() { Err(AppError::cancelled()) } else { Ok(()) }
    }

    fn is_media(&self, url: &Url) -> bool {
        let path = url.path().to_ascii_lowercase();
        MEDIA_ENDINGS.iter().any(|ending| path.ends_with(ending))
    }

    fn open_page(&self) -> Result<ResolvedPage> {
        if self.proxy.is_some() {
            return Err(AppError::new(ErrorCode::VerificationRequired,
                "Browser verification is unavailable with a custom proxy."));
        }
        self.engine.browser.resolve(self.link)
    }

    /// A link to a playlist or a file needs no page analysis at all.
    fn direct_media(&self, client: &WebClient, url: &Url) -> Option<Found> {
        let probe = network().block_on(probe_media(client, 0, self.link, &Headers::new())).ok()??;
        if probe.duration.is_none() && probe.master.is_none() {
            return None;
        }
        let file = url.path_segments()?.next_back()?;
        let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
        let page = ResolvedPage {
            page_url: self.link.into(),
            title: percent_decoded(stem),
            candidates: vec![(self.link.into(), Headers::new())],
            ..Default::default()
        };
        let (mut info, session) = self.read_page(client, page, Some(probe)).ok()?;
        // The user chose this exact file, however short it is.
        info.likely_preview = false;
        Some((info, session))
    }

    /// Read a known player's playlist from its page.
    fn packed_player(&self, client: &WebClient) -> Option<Found> {
        const MAX_PAGE_BYTES: usize = 2 * 1024 * 1024;
        let body = network().block_on(client.read(0, self.link, &Headers::new(), MAX_PAGE_BYTES)).ok()?;
        let html = String::from_utf8_lossy(&body.bytes);
        let page = ResolvedPage {
            page_url: self.link.into(),
            title: njav::page_property(&html, "title").unwrap_or_else(|| "Video".into()),
            user_agent: USER_AGENT.into(),
            covers: njav::page_property(&html, "image").into_iter().collect(),
            candidates: vec![(njav::playlist_from_page(&html)?, Headers::new())],
            ..Default::default()
        };
        self.read_page(client, page, None).ok()
    }

    /// Use what yt-dlp reported, unless it only guessed from a page's HTML.
    fn read_result(&self, client: &WebClient, raw: &Value) -> Result<Found> {
        let is_list = matches!(raw["_type"].as_str(), Some("playlist" | "multi_video"));
        let entries: Vec<&Value> = match raw["entries"].as_array().filter(|_| is_list) {
            Some(list) => list.iter().filter(|entry| entry.is_object()).collect(),
            None => vec![raw],
        };
        let Some(&entry) = entries.first() else {
            return Err(AppError::new(ErrorCode::FormatUnavailable, "The source did not expose a downloadable video."));
        };
        if entry["is_live"] == true || entry["live_status"] == "is_live" {
            return Err(AppError::new(ErrorCode::FormatUnavailable,
                "Live streams are unavailable in this portable. Use a recorded video link."));
        }
        for (_, format) in entries.iter().flat_map(|entry| media_of(entry)) {
            for (cookie, scope) in read_cookies(format["cookies"].as_str().unwrap_or_default()) {
                client.add_cookie(&cookie, &scope);
            }
        }
        let is_guess = matches!(entry["extractor_key"].as_str(), Some("Generic" | "HTML5MediaEmbed"))
            && entry["direct"] != true
            && !media_of(entry).any(|(media, _)| media == self.link);
        if is_guess && let Some(found) = self.main_video_of_page(client, &entries)? {
            return Ok(found);
        }
        self.describe_entry(client, entry, is_guess)
    }

    fn describe_entry(&self, client: &WebClient, entry: &Value, is_guess: bool) -> Result<Found> {
        let formats = formats_of(entry);
        let mut qualities = collect_qualities(&formats);
        let single_quality = qualities.is_empty();
        if single_quality && formats.iter().any(|format| format.has_video && format.is_certain) {
            qualities.push(VideoQuality::unknown(0, entry["filesize"].as_u64()));
        }
        let title = text(&entry["title"]).unwrap_or_else(|| "Untitled video".into());
        let webpage = text(&entry["webpage_url"]).unwrap_or_else(|| self.link.into());
        let duration = Some(seconds(&entry["duration"])).filter(|duration| *duration > 0.0);
        let id = text(&entry["id"]).filter(|_| {
            !matches!(entry["extractor_key"].as_str(), Some("Generic" | "HTML5MediaEmbed"))
        });
        let session = Session {
            links: [self.link.into(), webpage.clone()], proxy: self.proxy.map(str::to_owned), formats,
            client: client.clone(), cookies: Vec::new(), name: session_name(&title, id.as_deref()), single_quality,
        };
        let info = VideoInfo {
            title, webpage_url: webpage, duration_seconds: duration.map(|value| value as u64),
            uploader: text(&entry["uploader"]).or_else(|| text(&entry["channel"])), qualities,
            covers: text(&entry["thumbnail"]).into_iter().collect(),
            likely_preview: is_guess && duration.is_some_and(|value| value <= PREVIEW_SECONDS),
        };
        Ok((info, session))
    }

    /// Look past the clips in a page's HTML for the video the user meant.
    fn main_video_of_page(&self, client: &WebClient, entries: &[&Value]) -> Result<Option<Found>> {
        let mut candidates: Vec<(String, Headers)> = Vec::new();
        for (media, format) in entries.iter().flat_map(|entry| media_of(entry)) {
            if !candidates.iter().any(|(known, _)| known == media) {
                let mut headers: Headers = vec![("Referer".into(), self.link.into())];
                headers.extend(format["http_headers"].as_object().into_iter().flatten()
                    .filter(|(name, _)| matches!(name.as_str(), "Referer" | "Origin"))
                    .filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_owned()))));
                if headers.iter().filter(|(name, _)| name == "Referer").count() > 1 {
                    headers.remove(0);
                }
                candidates.push((media.into(), headers));
            }
        }
        let selected = network().block_on(select_main_media(client, candidates.clone())).main;
        let known = entries.iter().map(|entry| seconds(&entry["duration"])).fold(0.0, f64::max);
        let measured = selected.as_ref().and_then(|probe| probe.duration).unwrap_or(0.0);
        let longest = known.max(measured);
        if longest <= PREVIEW_SECONDS && self.proxy.is_none() {
            // Script players never appear in the HTML. Let the page start its
            // own player before accepting a clip as the video.
            self.stop_if_cancelled()?;
            let resolved = self.engine.browser.resolve(self.link).and_then(|page| self.read_page(client, page, None));
            if let Ok(found) = resolved
                && found.0.duration_seconds.unwrap_or(0) as f64 > longest
            {
                return Ok(Some(found));
            }
        }
        let Some(probe) = selected.filter(|_| measured >= known) else { return Ok(None) };
        let page = ResolvedPage {
            page_url: self.link.into(),
            title: text(&entries[0]["title"]).unwrap_or_else(|| "Video".into()),
            user_agent: USER_AGENT.into(),
            covers: text(&entries[0]["thumbnail"]).into_iter().collect(),
            candidates,
            ..Default::default()
        };
        self.read_page(client, page, Some(probe)).map(Some)
    }

    /// Measure the page's media, keep the main one and list its real qualities.
    fn read_page(&self, client: &WebClient, page: ResolvedPage, selected: Option<MediaProbe>) -> Result<Found> {
        for cookie in &page.cookies {
            if let Some(scope) = cookie.scope() {
                client.add_cookie(&cookie.header(), &scope);
            }
        }
        let candidates: Vec<_> =
            page.candidates.iter().map(|(link, sent)| (link.clone(), page.headers_for(sent))).collect();
        let selected = selected
            .or_else(|| network().block_on(select_main_media(client, candidates.clone())).main);
        let is_measured = selected.is_some();
        let probe = selected.unwrap_or_default();
        // An address that could not be measured was still proven by the page.
        let (media, headers) = candidates.iter().find(|(link, _)| *link == probe.url).or(candidates.first())
            .cloned().ok_or_else(|| AppError::new(ErrorCode::NotFound, "The source returned no video information."))?;
        self.engine.guard.parse(&media)?;

        let mut formats = probe.master.as_ref().map(|master| from_master(master, &headers)).unwrap_or_default();
        let mut described = None;
        if formats.is_empty() && is_manifest(&media) && (!is_measured || probe.is_master) {
            described = self.ytdlp().extract(&media, &self.engine_headers(&page, &headers), &|_| {}).ok();
            formats = described.as_ref().map(formats_of).unwrap_or_default();
        }
        let height = page.height.or(probe.height).unwrap_or(0);
        let mut qualities = collect_qualities(&formats);
        let single_quality = qualities.is_empty();
        if single_quality {
            qualities.push(VideoQuality::unknown(height, probe.size));
            if formats.is_empty() {
                let source = if is_manifest(&media) || (is_measured && probe.size.is_none()) {
                    Source::Playlist { url: media.clone() }
                } else {
                    Source::File { url: media.clone(), gentle: false }
                };
                formats.push(Format::found(&media, source, headers, height));
            }
        }
        let duration = probe.duration.or(page.duration)
            .or_else(|| Some(seconds(&described.as_ref()?["duration"])).filter(|value| *value > 0.0));
        let session = Session {
            links: [self.link.into(), page.page_url.clone()], proxy: self.proxy.map(str::to_owned), formats,
            client: client.clone(), cookies: page.cookies.iter().map(|cookie| cookie.engine_text()).collect(),
            name: session_name(&page.title, None), single_quality,
        };
        let info = VideoInfo {
            title: page.title, webpage_url: self.link.into(), duration_seconds: duration.map(|value| value as u64),
            uploader: None, qualities, covers: page.covers,
            likely_preview: duration.is_some_and(|value| value <= PREVIEW_SECONDS),
        };
        Ok((info, session))
    }

    fn engine_headers(&self, page: &ResolvedPage, headers: &Headers) -> Headers {
        let mut headers = headers.clone();
        let cookies: Vec<_> = page.cookies.iter().map(|cookie| format!("{}={}", cookie.name, cookie.value)).collect();
        if !cookies.is_empty() {
            headers.push(("Cookie".into(), cookies.join("; ")));
        }
        headers
    }
}

fn percent_decoded(text: &str) -> String {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, tail @ ..] = rest {
        let code = tail.get(..2).filter(|_| *first == b'%')
            .and_then(|digits| u8::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok());
        bytes.push(code.unwrap_or(*first));
        rest = if code.is_some() { &tail[2..] } else { tail };
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_single_stream_is_its_own_format() {
        let direct = json!({"url": "https://x/a.mp4", "ext": "mp4", "protocol": "https", "video_ext": "mp4"});
        assert_eq!(formats_of(&direct).len(), 1);
        assert_eq!(media_of(&direct).next().unwrap().0, "https://x/a.mp4");
        let listed = json!({"url": "https://x/0", "formats": [{"url": "https://x/1", "manifest_url": "https://x/m"}]});
        assert_eq!(media_of(&listed).next().unwrap().0, "https://x/m");
    }

    #[test]
    fn names_from_links_are_readable() {
        assert_eq!(percent_decoded("My%20video%C3%B1%zz"), "My videoñ%zz");
    }
}
