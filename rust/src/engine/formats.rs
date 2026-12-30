//! Choose which streams make up the quality the user picked.

use serde_json::{Value, json};
use url::Url;

use crate::domain::VideoQuality;
use crate::download::{Source, Track};
use crate::media::hls::{Master, Segment};
use crate::net::Headers;

/// One stream offered by a source.
#[derive(Clone, Debug)]
pub struct Format {
    pub height: u32,
    pub fps: Option<f64>,
    pub has_video: bool,
    pub has_audio: bool,
    /// False when the description omits codecs, as many playlists do.
    pub is_certain: bool,
    pub bytes: Option<u64>,
    /// Average rate, to compare streams without a size.
    pub bitrate: Option<f64>,
    pub extension: String,
    pub headers: Headers,
    /// None when only yt-dlp knows how to fetch this stream.
    pub source: Option<Source>,
    /// yt-dlp's own description, needed to let it download the stream.
    raw: Value,
}

/// Cookies in the form yt-dlp prints and reads them.
pub type CookieText = String;

fn positive(value: &Value) -> Option<f64> {
    value.as_f64().filter(|number| *number > 0.0)
}

impl Format {
    /// Read one entry of yt-dlp's `formats`. None when it cannot be downloaded.
    pub fn read(raw: &Value) -> Option<Self> {
        let protocol = raw["protocol"].as_str().unwrap_or("https");
        if raw["has_drm"] == true || !matches!(protocol, "http" | "https" | "m3u8" | "m3u8_native" | "http_dash_segments") {
            return None;
        }
        let url = raw["url"].as_str()?.to_owned();
        let codec = |name: &str| raw[name].as_str().filter(|codec| !codec.is_empty());
        let extension = raw["ext"].as_str().unwrap_or("mp4").to_owned();
        // Playlists with special keys or parameters stay with yt-dlp.
        let special = ["extra_param_to_segment_url", "extra_param_to_key_url", "hls_aes", "request_data"].iter()
            .any(|name| !raw[*name].is_null());
        let source = match protocol {
            _ if special => None,
            "http" | "https" => {
                Some(Source::File { url, gentle: !raw["downloader_options"]["http_chunk_size"].is_null() })
            }
            "http_dash_segments" => dash_pieces(raw).map(Source::Pieces),
            _ => Some(Source::Playlist { url }),
        };
        Some(Self {
            height: raw["height"].as_u64().and_then(|value| value.try_into().ok()).unwrap_or(0),
            fps: positive(&raw["fps"]),
            has_video: codec("vcodec") != Some("none"),
            has_audio: codec("acodec") != Some("none"),
            is_certain: codec("vcodec").is_some() || raw["video_ext"].as_str().is_some_and(|ext| ext != "none"),
            bytes: positive(&raw["filesize"]).or_else(|| positive(&raw["filesize_approx"])).map(|size| size as u64),
            bitrate: positive(&raw["tbr"]),
            extension, source,
            headers: read_headers(&raw["http_headers"]),
            raw: raw.clone(),
        })
    }

    /// Describe a stream found without yt-dlp.
    pub fn found(url: &str, source: Source, headers: Headers, height: u32) -> Self {
        let is_file = matches!(source, Source::File { .. });
        let path = Url::parse(url).map(|url| url.path().to_ascii_lowercase()).unwrap_or_default();
        let extension = path.rsplit_once('.').map(|(_, extension)| extension)
            .filter(|extension| is_file && ["webm", "mkv", "mov", "avi", "m4v"].contains(extension)).unwrap_or("mp4");
        let fields: serde_json::Map<String, Value> =
            headers.iter().map(|(name, value)| (name.clone(), Value::from(value.as_str()))).collect();
        Self {
            height, fps: None, has_video: true, has_audio: true, is_certain: true, bytes: None, bitrate: None,
            extension: extension.into(),
            raw: json!({
                "url": url, "ext": extension, "protocol": if is_file { "https" } else { "m3u8_native" },
                "http_headers": fields,
            }),
            headers, source: Some(source),
        }
    }

    fn track(&self) -> Option<Track> {
        let weight = self.bytes.map(|size| size as f64).or(self.bitrate).unwrap_or(0.0);
        Some(Track { source: self.source.clone()?, headers: self.headers.clone(), weight })
    }
}

fn read_headers(value: &Value) -> Headers {
    value.as_object().into_iter().flatten()
        .filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_owned()))).collect()
}

fn dash_pieces(raw: &Value) -> Option<Vec<Segment>> {
    let base = raw["fragment_base_url"].as_str().and_then(|base| Url::parse(base).ok());
    raw["fragments"].as_array().filter(|list| !list.is_empty())?.iter().map(|piece| {
        let url = match piece["url"].as_str() {
            Some(url) => url.to_owned(),
            None => base.as_ref()?.join(piece["path"].as_str()?).ok()?.into(),
        };
        Some(Segment { url: url.into(), range: None, key: None })
    }).collect()
}

/// Turn the resolutions of a master playlist into formats, best last.
pub fn from_master(master: &Master, headers: &Headers) -> Vec<Format> {
    let mut formats = Vec::new();
    for variant in master.variants.iter().filter(|variant| !variant.is_audio_only()) {
        let source = Source::Playlist { url: variant.url.clone() };
        let mut format = Format::found(&variant.url, source, headers.clone(), variant.height);
        format.fps = variant.fps;
        format.bitrate = Some(variant.bandwidth as f64 / 1000.0).filter(|rate| *rate > 0.0);
        if let Some(audio) = master.audio_for(variant) {
            format.has_audio = false;
            let mut track = Format::found(&audio.url, Source::Playlist { url: audio.url.clone() }, headers.clone(), 0);
            track.has_video = false;
            track.bitrate = Some(128.0);
            formats.push(track);
        }
        formats.push(format);
    }
    formats.sort_by(|a, b| {
        (a.height, a.fps.unwrap_or(0.0), a.bitrate.unwrap_or(0.0))
            .partial_cmp(&(b.height, b.fps.unwrap_or(0.0), b.bitrate.unwrap_or(0.0)))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    formats
}

/// List each resolution once, from best to smallest.
pub fn collect_qualities(formats: &[Format]) -> Vec<VideoQuality> {
    let mut qualities: Vec<VideoQuality> = Vec::new();
    for format in formats.iter().filter(|format| format.has_video && format.height > 0) {
        let candidate = VideoQuality { height: format.height, estimated_bytes: format.bytes, fps: format.fps };
        match qualities.iter_mut().find(|quality| quality.height == format.height) {
            Some(known) if candidate.estimated_bytes > known.estimated_bytes => *known = candidate,
            Some(_) => {}
            None => qualities.push(candidate),
        }
    }
    qualities.sort_by_key(|quality| std::cmp::Reverse(quality.height));
    qualities
}

/// The streams of one quality.
#[derive(Clone, Debug)]
pub struct Choice {
    pub video: Format,
    pub audio: Option<Format>,
}

/// Pick the best streams of a height. Height 0 accepts any. Lists end with the best.
pub fn choose(formats: &[Format], height: u32) -> Option<Choice> {
    let fits = |format: &&Format| format.has_video && (height == 0 || format.height == height);
    let audio = formats.iter().rfind(|format| format.has_audio && !format.has_video);
    if height == 0 {
        let video = formats.iter().rfind(|format| fits(format) && (format.has_audio || audio.is_some()))
            .or_else(|| formats.iter().rfind(fits))?;
        return Some(Choice { audio: audio.filter(|_| !video.has_audio).cloned(), video: video.clone() });
    }
    let separate = formats.iter().rfind(|format| fits(format) && !format.has_audio);
    let complete = formats.iter().rfind(|format| fits(format) && format.has_audio);
    match (separate, audio, complete) {
        (Some(video), Some(audio), _) => Some(Choice { video: video.clone(), audio: Some(audio.clone()) }),
        (_, _, Some(video)) => Some(Choice { video: video.clone(), audio: None }),
        // The sound may exist only inside another resolution. The smallest one
        // is enough. Some videos have no sound at all.
        (Some(video), None, None) => Some(Choice {
            video: video.clone(),
            audio: formats.iter().find(|format| format.has_audio)
                .map(|format| Format { has_video: false, ..format.clone() }),
        }),
        (None, _, None) => None,
    }
}

impl Choice {
    fn formats(&self) -> impl Iterator<Item = &Format> {
        std::iter::once(&self.video).chain(&self.audio)
    }

    /// Tracks for the built-in downloader, when it supports all of them.
    pub fn tracks(&self) -> Option<Vec<Track>> {
        self.formats().map(Format::track).collect()
    }

    pub fn extension(&self) -> &str {
        if self.audio.is_some() { "mp4" } else { &self.video.extension }
    }

    /// Describe exactly these streams so yt-dlp can download them.
    pub fn for_ytdlp(&self, cookies: &[CookieText]) -> Value {
        let formats: Vec<Value> = self.formats().enumerate().map(|(index, format)| {
            let mut raw = format.raw.clone();
            raw["format_id"] = index.to_string().into();
            raw["vcodec"] = if format.has_video { raw["vcodec"].as_str().unwrap_or("h264").into() } else { "none".into() };
            raw["acodec"] = if format.has_audio { raw["acodec"].as_str().unwrap_or("aac").into() } else { "none".into() };
            if raw["cookies"].is_null() && !cookies.is_empty() {
                raw["cookies"] = cookies.join("; ").into();
            }
            raw
        }).collect();
        json!({ "id": "media", "title": "media", "extractor": "generic", "extractor_key": "Generic", "formats": formats })
    }

    pub fn selector(&self) -> &'static str {
        if self.audio.is_some() { "0+1" } else { "0" }
    }
}

/// Split yt-dlp's cookie text into `Set-Cookie` values with their address.
pub fn read_cookies(text: &str) -> Vec<(String, Url)> {
    let mut cookies: Vec<(String, String, String, bool)> = Vec::new();
    for part in text.split("; ") {
        let (name, value) = part.split_once('=').unwrap_or((part, ""));
        let value = value.trim_matches('"');
        match (name.to_ascii_lowercase().as_str(), cookies.last_mut()) {
            ("domain", Some(cookie)) => cookie.1 = value.into(),
            ("path", Some(cookie)) => cookie.2 = value.into(),
            ("secure", Some(cookie)) => cookie.3 = true,
            ("expires" | "max-age" | "httponly" | "version" | "samesite" | "comment", Some(_)) => {}
            _ if part.contains('=') => cookies.push((part.into(), String::new(), "/".into(), false)),
            _ => {}
        }
    }
    cookies.into_iter().filter_map(|(cookie, domain, path, secure)| {
        let host = domain.trim_start_matches('.');
        let url = Url::parse(&format!("{}://{host}{path}", if secure { "https" } else { "http" })).ok()?;
        // A cookie for one address must not gain a domain rule.
        let scope = if domain.starts_with('.') { format!("; Domain={host}") } else { String::new() };
        Some((format!("{cookie}{scope}; Path={path}{}", if secure { "; Secure" } else { "" }), url))
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn format(id: &str, height: u64, video: &str, audio: &str) -> Format {
        Format::read(&json!({ "url": format!("https://x.example/{id}"), "protocol": "https", "height": height,
            "vcodec": video, "acodec": audio, "ext": "mp4" })).unwrap()
    }

    fn picked(formats: &[Format], height: u32) -> Option<(String, Option<String>)> {
        let link = |format: &Format| format.raw["url"].as_str().unwrap().rsplit('/').next().unwrap().to_owned();
        choose(formats, height).map(|choice| (link(&choice.video), choice.audio.as_ref().map(link)))
    }

    #[test]
    fn best_streams_of_the_height_are_combined() {
        let formats = [format("a1", 0, "none", "aac"), format("a2", 0, "none", "opus"), format("m", 360, "h264", "aac"),
            format("v720", 720, "h264", "none"), format("v1080", 1080, "h264", "none"), format("v1080b", 1080, "vp9", "none")];
        assert_eq!(picked(&formats, 1080), Some(("v1080b".into(), Some("a2".into()))));
        assert_eq!(picked(&formats, 360), Some(("m".into(), None)));
        assert_eq!(picked(&formats, 0), Some(("v1080b".into(), Some("a2".into()))));
        assert_eq!(picked(&formats, 480), None);
        assert_eq!(picked(&formats[3..4], 720), Some(("v720".into(), None)));
        assert_eq!(collect_qualities(&formats).iter().map(|q| q.height).collect::<Vec<_>>(), [1080, 720, 360]);
    }

    #[test]
    fn protected_and_unknown_transports_are_skipped() {
        for raw in [json!({"url": "https://x/a", "has_drm": true}), json!({"url": "rtmp://x/a", "protocol": "rtmp"}),
            json!({"url": "https://x/a", "protocol": "mhtml"}), json!({"protocol": "https"})] {
            assert!(Format::read(&raw).is_none(), "{raw}");
        }
    }

    #[test]
    fn dash_pieces_join_their_base() {
        let raw = json!({"url": "https://x/m.mpd", "protocol": "http_dash_segments", "fragment_base_url": "https://x/v/",
            "fragments": [{"path": "init.mp4"}, {"url": "https://y/1.m4s", "duration": 2}]});
        let Some(Source::Pieces(pieces)) = Format::read(&raw).unwrap().source else { panic!("expected pieces") };
        assert_eq!(pieces.iter().map(|piece| &*piece.url).collect::<Vec<_>>(), ["https://x/v/init.mp4", "https://y/1.m4s"]);
    }

    #[test]
    fn cookie_text_keeps_domains() {
        let cookies = read_cookies("a=1; Domain=.x.example; Path=/; Secure; Expires=99; b=\"2=3\"; Domain=y.example; Path=/v");
        assert_eq!(cookies[0].0, "a=1; Domain=x.example; Path=/; Secure");
        assert_eq!(cookies[0].1.as_str(), "https://x.example/");
        assert_eq!((cookies[1].0.as_str(), cookies[1].1.as_str()), ("b=\"2=3\"; Path=/v", "http://y.example/v"));
    }
}
