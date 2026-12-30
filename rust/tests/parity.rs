//! Compare every shared rule with answers recorded from the Python version.

use std::net::IpAddr;

use serde_json::Value;
use video_downloader::domain::links::{is_public, proxy_url, public_url};
use video_downloader::domain::names::file_stem;
use video_downloader::domain::progress::ProgressPresenter;
use video_downloader::domain::text::{display_text, format_bytes, format_duration};
use video_downloader::domain::{DownloadProgress, ProgressState, VideoQuality};
use video_downloader::engine::errors::explain;
use video_downloader::engine::formats::{Format, choose, collect_qualities};
use video_downloader::media::hls::{parse_master, playlist_duration};
use video_downloader::media::probe::{MediaProbe, dash_duration, longest, mp4_duration};

/// Check `actual` against every recorded pair and list the differences.
///
/// `improved` recognizes the inputs whose answer was changed on purpose.
fn compare_except(name: &str, improved: impl Fn(&Value) -> bool, actual: impl Fn(&Value) -> Value) {
    let golden: Value = serde_json::from_str(include_str!("golden.json")).unwrap();
    let cases = golden[name].as_array().unwrap();
    assert!(!cases.is_empty());
    let differences: Vec<String> = cases.iter().filter(|case| !improved(&case[0])).filter_map(|case| {
        let (input, expected) = (&case[0], &case[1]);
        let found = actual(input);
        (!same(&found, expected)).then(|| format!("{input}\n  python: {expected}\n  rust:   {found}"))
    }).collect();
    assert!(differences.is_empty(), "{} of {} differ:\n{}", differences.len(), cases.len(),
        differences.iter().take(12).cloned().collect::<Vec<_>>().join("\n"));
}

fn compare(name: &str, actual: impl Fn(&Value) -> Value) {
    compare_except(name, |_| false, actual);
}

/// Integers and floats with the same value are equal; sums may differ in the last bits.
fn same(a: &Value, b: &Value) -> bool {
    match (a.as_f64(), b.as_f64(), a.as_array(), b.as_array()) {
        (Some(a), Some(b), ..) => (a - b).abs() <= 1e-9 * a.abs().max(1.0),
        (_, _, Some(a), Some(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b)),
        _ => a == b,
    }
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

#[test]
fn links() {
    // Python refused these two later, when it resolved the host.
    let improved = |link: &Value| ["http://foo.localhost/", "http://224.0.0.1/"].contains(&text(link));
    compare_except("links", improved, |link| match public_url(text(link)) {
        Ok(_) => vec![Value::from(true), text(link).trim().into()].into(),
        Err(message) => vec![Value::from(false), message.into()].into(),
    });
}

#[test]
fn proxies() {
    compare("proxies", |proxy| match proxy_url(text(proxy)) {
        Ok(proxy) => vec![Value::from(true), proxy.into()].into(),
        Err(message) => vec![Value::from(false), message.into()].into(),
    });
}

#[test]
fn addresses() {
    // The obsolete site-local range is private, although Python calls it global.
    compare_except("ips", |address| text(address).starts_with("fec0:"), |address| is_public(text(address).parse::<IpAddr>().unwrap()).into());
}

#[test]
fn playlists_and_headers() {
    compare("playlists", |playlist| playlist_duration(text(playlist)).into());
    compare("mpds", |manifest| dash_duration(text(manifest)).into());
    compare("mp4", |header| {
        let digits = text(header).as_bytes();
        let bytes: Vec<u8> = digits.chunks(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap()).collect();
        mp4_duration(&bytes).into()
    });
    compare("masters", |playlist| {
        let mut variants: Vec<_> = parse_master(text(playlist), "https://a.example/x/m.m3u8").variants.into_iter()
            .map(|variant| (variant.height, variant.bandwidth, variant.url)).collect();
        variants.sort();
        variants.into_iter().map(|(height, rate, url)| Value::from(vec![Value::from(height), rate.into(), url.into()])).collect()
    });
}

#[test]
fn the_same_main_video_is_chosen() {
    compare("probes", |items| {
        let probes = items.as_array().unwrap().iter().map(|item| MediaProbe {
            url: text(&item["url"]).into(), duration: item["duration"].as_f64(),
            height: item["height"].as_u64().map(|value| value as u32), size: item["size"].as_u64(),
            is_master: item["is_master"] == true, master: None,
        });
        longest(probes).map(|probe| probe.url).into()
    });
}

#[test]
fn texts() {
    compare("texts", |value| display_text(text(value), "F").into());
    compare("durations", |value| format_duration(value.as_f64()).into());
    compare("sizes", |value| format_bytes(value.as_f64()).into());
    compare("messages", |value| {
        let code = format!("{:?}", explain(&format!("ERROR: {}", text(value))).code);
        let mut name = String::new();
        for c in code.chars() {
            if c.is_uppercase() && !name.is_empty() {
                name.push('_');
            }
            name.push(c.to_ascii_uppercase());
        }
        name.into()
    });
    compare("qualities", |value| VideoQuality {
        height: value["height"].as_u64().unwrap() as u32, estimated_bytes: value["bytes"].as_u64(),
        fps: value["fps"].as_f64(),
    }.label().into());
}

#[test]
fn names() {
    // Python left names that Windows changes or refuses, such as "CON" or "name.".
    let improved = |title: &Value| {
        let title = text(title);
        title.len() > 200 || title == "CON" || title.starts_with([' ', '.']) || title.ends_with('.') || title.contains(['\n', '\t'])
    };
    compare_except("titles", improved, |title| file_stem(text(title)).into());
}

#[test]
fn progress() {
    let golden: Value = serde_json::from_str(include_str!("golden.json")).unwrap();
    for case in golden["progress"].as_array().unwrap() {
        let mut presenter = ProgressPresenter::default();
        for (sample, expected) in case["samples"].as_array().unwrap().iter().zip(case["views"].as_array().unwrap()) {
            let view = presenter.update(&DownloadProgress {
                downloaded_bytes: sample["bytes"].as_u64().unwrap(), total_bytes: sample["total"].as_u64(),
                bytes_per_second: sample["speed"].as_f64(), eta_seconds: sample["eta"].as_f64(),
                completed_fraction: sample["fraction"].as_f64(),
                ..DownloadProgress::phase(ProgressState::Downloading, "")
            }, sample["now"].as_f64().unwrap());
            let found = Value::from(vec![
                Value::from(view.fraction), view.speed.into(), view.remaining.into(), view.downloaded.into(),
            ]);
            assert!(same(&found, expected), "{sample}\n  python: {expected}\n  rust:   {found}");
        }
    }
}

#[test]
fn selections() {
    let golden: Value = serde_json::from_str(include_str!("golden.json")).unwrap();
    let last = |format: &Format| match &format.source {
        Some(video_downloader::download::Source::File { url, .. }) => url[url.len() - 1..].to_owned(),
        _ => unreachable!(),
    };
    let mut differences = Vec::new();
    for case in golden["selections"].as_array().unwrap() {
        let formats: Vec<Format> = case["formats"].as_array().unwrap().iter().filter_map(Format::read).collect();
        let qualities: Vec<Value> = collect_qualities(&formats).into_iter()
            .map(|quality| vec![Value::from(quality.height), quality.estimated_bytes.into(), quality.fps.into()].into()).collect();
        assert!(same(&qualities.into(), &case["qualities"]));
        for height in [0, 360, 720, 1080] {
            let found: Value = choose(&formats, height)
                .map(|choice| std::iter::once(&choice.video).chain(&choice.audio).map(last).collect::<Vec<_>>()).into();
            let expected = &case["chosen"][height.to_string()];
            // Python offered some silent resolutions but could not download them.
            let has_video = formats.iter().any(|format| format.has_video && (height == 0 || format.height == height));
            if found != *expected && (has_video != expected.is_null() || !has_video && !found.is_null()) {
                differences.push(format!("{height} of {:?}: python {expected} rust {found}",
                    formats.iter().map(|f| (last(f), f.height, f.has_video, f.has_audio)).collect::<Vec<_>>()));
            }
        }
    }
    assert!(differences.is_empty(), "{}:\n{}", differences.len(), differences[..differences.len().min(12)].join("\n"));
}
