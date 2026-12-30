//! Read HLS playlists.

use std::sync::Arc;

use url::Url;

/// One resolution of a master playlist.
#[derive(Clone, Debug, PartialEq)]
pub struct Variant {
    pub url: String,
    pub height: u32,
    pub bandwidth: u64,
    pub fps: Option<f64>,
    pub codecs: String,
    pub audio_group: Option<String>,
}

impl Variant {
    /// Audio-only entries exist for slow connections and are not a resolution.
    pub fn is_audio_only(&self) -> bool {
        self.height == 0 && !self.codecs.is_empty()
            && self.codecs.split(',').all(|codec| {
                ["mp4a", "ac-3", "ec-3", "opus", "flac", "mp3"].iter().any(|audio| codec.trim().starts_with(audio))
            })
    }
}

/// A separate audio stream.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioTrack {
    pub group: String,
    pub url: String,
    pub is_default: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Master {
    pub variants: Vec<Variant>,
    pub audio: Vec<AudioTrack>,
}

impl Master {
    /// The stream to play beside `variant`, when its audio is separate.
    pub fn audio_for(&self, variant: &Variant) -> Option<&AudioTrack> {
        let group = variant.audio_group.as_deref()?;
        let mut tracks = self.audio.iter().filter(|track| track.group == group);
        let first = tracks.clone().next();
        tracks.find(|track| track.is_default).or(first)
    }
}

/// How a segment is encrypted. Only the open AES-128 scheme is supported.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    pub url: String,
    pub iv: [u8; 16],
}

/// One piece of media, in playing order.
#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    pub url: Arc<str>,
    /// First byte and length, when several segments share a file.
    pub range: Option<(u64, u64)>,
    pub key: Option<Key>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MediaPlaylist {
    pub segments: Vec<Segment>,
    pub duration: f64,
    pub is_complete: bool,
    /// The media uses a licensed protection scheme.
    pub is_protected: bool,
    /// Fragmented MP4 instead of MPEG-TS.
    pub is_fragmented: bool,
}

/// True for the text of any HLS playlist.
pub fn is_playlist(body: &[u8]) -> bool {
    let body = body.strip_prefix(b"\xef\xbb\xbf").unwrap_or(body);
    body.trim_ascii_start().starts_with(b"#EXTM3U")
}

/// Split `NAME=value,NAME="a,b"` without breaking quoted commas.
fn attributes(text: &str) -> impl Iterator<Item = (&str, &str)> {
    let mut rest = text;
    std::iter::from_fn(move || {
        let (name, after) = rest.split_once('=')?;
        let (value, next) = if let Some(quoted) = after.strip_prefix('"') {
            let (value, next) = quoted.split_once('"')?;
            (value, next.trim_start_matches([',', ' ']))
        } else {
            after.split_once(',').unwrap_or((after, ""))
        };
        rest = next;
        Some((name.trim().trim_start_matches(','), value.trim()))
    })
}

fn attribute<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    attributes(text).find(|(key, _)| *key == name).map(|(_, value)| value)
}

fn join(base: &str, target: &str) -> Option<String> {
    Url::parse(base).ok()?.join(target).ok().map(String::from)
}

/// Read a master playlist. The result has no variants for a media playlist.
pub fn parse_master(text: &str, base: &str) -> Master {
    let mut master = Master::default();
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    while let Some(line) = lines.next() {
        if let Some(fields) = line.strip_prefix("#EXT-X-MEDIA:") {
            if attribute(fields, "TYPE") == Some("AUDIO")
                && let (Some(group), Some(url)) = (attribute(fields, "GROUP-ID"),
                                                   attribute(fields, "URI").and_then(|uri| join(base, uri)))
            {
                let is_default = attribute(fields, "DEFAULT") == Some("YES");
                master.audio.push(AudioTrack { group: group.into(), url, is_default });
            }
        } else if let Some(fields) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            let Some(url) = lines.find(|line| !line.starts_with('#')).and_then(|uri| join(base, uri)) else { break };
            let height = attribute(fields, "RESOLUTION")
                .and_then(|value| value.split_once(['x', 'X'])?.1.parse().ok()).unwrap_or(0);
            master.variants.push(Variant {
                url, height,
                bandwidth: attribute(fields, "BANDWIDTH").and_then(|value| value.parse().ok()).unwrap_or(0),
                fps: attribute(fields, "FRAME-RATE").and_then(|value| value.parse().ok()),
                codecs: attribute(fields, "CODECS").unwrap_or_default().into(),
                audio_group: attribute(fields, "AUDIO").map(str::to_owned),
            });
        }
    }
    master
}

/// Total length declared by a media playlist.
pub fn playlist_duration(text: &str) -> Option<f64> {
    let total: f64 = text.lines()
        .filter_map(|line| line.trim_start().strip_prefix("#EXTINF:"))
        .filter_map(|value| {
            let value = value.trim_start();
            let end = value.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(value.len());
            value[..end].parse::<f64>().ok()
        })
        .sum();
    (total > 0.0).then_some(total)
}

fn byte_range(text: &str, previous_end: u64) -> Option<(u64, u64)> {
    let (length, start) = text.trim().split_once('@').map_or((text.trim(), None), |(n, o)| (n, Some(o)));
    let start = match start {
        Some(start) => start.trim().parse().ok()?,
        None => previous_end,
    };
    Some((start, length.trim().parse().ok()?))
}

fn parse_iv(text: &str) -> Option<[u8; 16]> {
    let digits = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X"))?;
    Some(u128::from_str_radix(digits, 16).ok()?.to_be_bytes())
}

/// Read a media playlist into the exact pieces to download.
pub fn parse_media(text: &str, base: &str) -> MediaPlaylist {
    let mut playlist = MediaPlaylist { duration: playlist_duration(text).unwrap_or(0.0), ..Default::default() };
    let mut sequence: u64 = 0;
    let mut key: Option<(String, Option<[u8; 16]>)> = None;
    let mut range = None;
    let mut previous: (Arc<str>, u64) = ("".into(), 0);
    let make_key = |key: &Option<(String, Option<[u8; 16]>)>, sequence: u64| {
        key.as_ref().map(|(url, iv)| Key {
            url: url.clone(), iv: iv.unwrap_or_else(|| u128::from(sequence).to_be_bytes()),
        })
    };
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if let Some(value) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            sequence = value.trim().parse().unwrap_or(0);
        } else if let Some(value) = line.strip_prefix("#EXT-X-BYTERANGE:") {
            range = Some(value.to_owned());
        } else if let Some(fields) = line.strip_prefix("#EXT-X-KEY:") {
            match attribute(fields, "METHOD") {
                Some("NONE") | None => key = None,
                Some("AES-128") if attribute(fields, "KEYFORMAT").is_none_or(|format| format == "identity") => {
                    key = attribute(fields, "URI").and_then(|uri| join(base, uri))
                        .map(|url| (url, attribute(fields, "IV").and_then(parse_iv)));
                    playlist.is_protected |= key.is_none();
                }
                Some(_) => playlist.is_protected = true,
            }
        } else if let Some(fields) = line.strip_prefix("#EXT-X-MAP:") {
            if let Some(url) = attribute(fields, "URI").and_then(|uri| join(base, uri)) {
                playlist.is_fragmented = true;
                playlist.segments.push(Segment {
                    url: url.into(), range: attribute(fields, "BYTERANGE").and_then(|text| byte_range(text, 0)),
                    key: make_key(&key, sequence),
                });
            }
        } else if line == "#EXT-X-ENDLIST" || line == "#EXT-X-PLAYLIST-TYPE:VOD" {
            playlist.is_complete = true;
        } else if !line.starts_with('#') {
            let Some(url) = join(base, line) else { continue };
            // Consecutive ranges of one file omit the start of the later ones.
            let url: Arc<str> = if *previous.0 == *url { previous.0.clone() } else { url.into() };
            let start = if Arc::ptr_eq(&url, &previous.0) { previous.1 } else { 0 };
            let range = range.take().and_then(|text| byte_range(&text, start));
            previous = (url.clone(), range.map_or(0, |(start, length)| start + length));
            playlist.segments.push(Segment { url, range, key: make_key(&key, sequence) });
            sequence += 1;
        }
    }
    playlist
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const BASE: &str = "https://cdn.example/v/master.m3u8?t=1";

    #[test]
    fn master_lists_resolutions_and_separate_audio() {
        let master = parse_master("#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"X, Y\",URI=\"x.m3u8\"\n\
            #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",DEFAULT=YES,URI=\"/y.m3u8\"\n\
            #EXT-X-STREAM-INF:AVERAGE-BANDWIDTH=1,BANDWIDTH=900,CODECS=\"avc1.4,mp4a.40.2\",RESOLUTION=1280x720,FRAME-RATE=29.97,AUDIO=\"a\"\n\
            # comment\n720/i.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=64,CODECS=\"mp4a.40.2\"\naudio.m3u8\n", BASE);
        assert_eq!(master.variants.len(), 2);
        let best = &master.variants[0];
        assert_eq!((best.height, best.bandwidth, best.fps), (720, 900, Some(29.97)));
        assert_eq!(best.url, "https://cdn.example/v/720/i.m3u8");
        assert_eq!(master.audio_for(best).unwrap().url, "https://cdn.example/y.m3u8");
        assert!(!best.is_audio_only() && master.variants[1].is_audio_only());
    }

    #[test]
    fn media_playlist_keeps_order_ranges_and_keys() {
        let playlist = parse_media("#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:7\n#EXT-X-MAP:URI=\"init.mp4\",BYTERANGE=\"100@0\"\n\
            #EXTINF:4.5,\n#EXT-X-BYTERANGE:50@100\nall.mp4\n#EXTINF:4.5,\n#EXT-X-BYTERANGE:60\nall.mp4\n\
            #EXT-X-KEY:METHOD=AES-128,URI=\"k\"\n#EXTINF:1,\nb.ts\n\
            #EXT-X-KEY:METHOD=AES-128,URI=\"k\",IV=0x10\n#EXTINF:1,\nc.ts\n#EXT-X-KEY:METHOD=NONE\nd.ts\n#EXT-X-ENDLIST\n", BASE);
        let ranges: Vec<_> = playlist.segments.iter().map(|segment| segment.range).collect();
        assert_eq!(ranges, [Some((0, 100)), Some((100, 50)), Some((150, 60)), None, None, None]);
        assert_eq!(playlist.segments[3].key.as_ref().unwrap().iv[15], 9); // sequence number
        assert_eq!(playlist.segments[4].key.as_ref().unwrap().iv[15], 0x10);
        assert!(playlist.segments[5].key.is_none());
        assert!(playlist.is_complete && playlist.is_fragmented && !playlist.is_protected);
        assert_eq!(playlist.duration, 11.0);
    }

    #[test]
    fn licensed_protection_is_recognized() {
        for method in ["SAMPLE-AES", "SAMPLE-AES-CTR", "AES-128,KEYFORMAT=\"com.widevine\""] {
            let text = format!("#EXTM3U\n#EXT-X-KEY:METHOD={method},URI=\"skd://x\"\n#EXTINF:1,\na.ts\n");
            assert!(parse_media(&text, BASE).is_protected, "{method}");
        }
    }

    proptest! {
        #[test]
        fn arbitrary_text_never_panics(text in "(#EXT-X-(KEY|MAP|BYTERANGE|STREAM-INF|MEDIA):[A-Z=\",0-9@x-]{0,40}\n|#EXTINF:[0-9.,]{0,9}\n|[a-z/.]{1,9}\n|\\PC{0,20}\n){0,30}") {
            parse_media(&text, BASE);
            parse_master(&text, BASE);
        }
    }
}
