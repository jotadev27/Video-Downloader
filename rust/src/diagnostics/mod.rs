//! A private, offline end-to-end check with a temporary local video.

pub mod fixture;

use std::error::Error;
use std::fs::{self, File};
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use crate::app::Application;
use crate::domain::ErrorCode;
use crate::engine::VideoEngine;
use crate::engine::formats::{Format, choose};
use crate::engine::ytdlp::YtDlp;
use crate::guard::{NetworkGuard, SiteGuard};
use crate::media::validator;
use crate::runtime::{find_tool, hidden_command, temporary_folder};

use fixture::Fixture;

type Check = Result<(), Box<dyn Error>>;

/// Run every check and print one line per stage. Returns true when all pass.
pub fn run() -> bool {
    let mut passes = true;
    let mut stage = |name: &str, check: &dyn Fn() -> Check| {
        // Messages of this application never contain addresses or user data.
        let result = check();
        println!("{name}: {}", result.as_ref().map_or_else(|error| format!("FAILED ({error})"), |()| "OK".into()));
        passes &= result.is_ok();
        result.is_ok()
    };
    if !stage("tools", &check_tools) {
        return false;
    }
    let Ok(folder) = temporary_folder("videodownloader-check-") else { return false };
    let root = folder.path();
    if stage("media_generation", &|| generate_media(root)) {
        match Fixture::start(root) {
            Ok(fixture) => {
                let checks = Checks { root, fixture: &fixture };
                stage("private_firefox_redirect_iframe", &|| checks.page());
                stage("parallel_file_download", &|| checks.link("/sample.mp4", 90));
                stage("native_hls_aes128", &|| checks.link("/playlist.m3u8", 90));
                stage("ytdlp_engine", &|| checks.engine());
            }
            Err(_) => {
                stage("local_server", &|| Err("no local port".into()));
            }
        }
        stage("video_format_validation", &|| check_validation(root));
        stage("video_over_2gb", &|| check_large_file(root));
    }
    stage("site_threat_filter", &check_threat_filter);
    let path = root.to_owned();
    drop(folder);
    stage("temporary_files_removed", &|| if path.exists() { Err("files remain".into()) } else { Ok(()) });
    passes
}

fn check_tools() -> Check {
    let mut names = vec!["firefox", "ffmpeg", "ffprobe", "node", "yt-dlp"];
    if cfg!(target_os = "linux") {
        names.push("bwrap");
    }
    match names.iter().find(|name| find_tool(name).is_none()) {
        Some(name) => Err(format!("{name} is missing").into()),
        None => Ok(()),
    }
}

/// Create a tiny video and an encrypted playlist of it.
pub fn generate_media(root: &Path) -> Check {
    let ffmpeg = |arguments: &[&str]| -> Check {
        let program = find_tool("ffmpeg").ok_or("ffmpeg is missing")?;
        let status = hidden_command(&program).args(["-v", "error", "-y"]).args(arguments).current_dir(root)
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status()?;
        if status.success() { Ok(()) } else { Err("FFmpeg failed".into()) }
    };
    ffmpeg(&["-f", "lavfi", "-i", "testsrc=s=160x90:r=10", "-t", "2", "-c:v", "mpeg4", "sample.mp4"])?;
    fs::write(root.join("key.bin"), *b"0123456789abcdef")?;
    fs::write(root.join("key-info"), "key.bin\nkey.bin\n")?;
    ffmpeg(&["-i", "sample.mp4", "-c:v", "mpeg2video", "-r", "25", "-f", "hls", "-hls_time", "1", "-hls_key_info_file", "key-info",
        "-hls_list_size", "0", "playlist.m3u8"])?;
    fs::write(root.join("page.html"), "<title>Diagnostic video</title><script>setTimeout(() => {\
        let frame=document.createElement('iframe');frame.src='/player.html';document.body.append(frame)},250)</script>")?;
    fs::write(root.join("player.html"), "<video class=preview style='display:none'></video>\
        <video preload=none controls><source src='/sample.mp4'></video>")?;
    Ok(())
}

struct Checks<'a> {
    root: &'a Path,
    fixture: &'a Fixture,
}

impl Checks<'_> {
    fn application(&self) -> Application {
        Application::new(Arc::new(VideoEngine::new(Arc::new(NetworkGuard::for_fixture(self.fixture.port())))))
    }

    fn link(&self, path: &str, height: u32) -> Check {
        self.download(path, height).map(drop)
    }

    fn download(&self, path: &str, height: u32) -> Result<crate::domain::VideoInfo, Box<dyn Error>> {
        let (application, cancel) = (self.application(), CancellationToken::new());
        let target = tempfile::tempdir_in(self.root)?;
        let link = self.fixture.link(path);
        let result = application.inspect(&link, None, &cancel).and_then(|info| {
            let result = application.download(&link, target.path(), info.qualities[0].height, None, &cancel, &|_| {})?;
            Ok((info, result))
        });
        application.engine().shut_down();
        let (info, result) = result?;
        if result.actual_height != height {
            return Err("the video has a wrong size".into());
        }
        if path.ends_with(".mp4") && fs::read(&result.file_path)? != fs::read(self.root.join("sample.mp4"))? {
            return Err("the downloaded bytes differ".into());
        }
        Ok(info)
    }

    /// The page redirects, sets a cookie and hides its player in a frame.
    fn page(&self) -> Check {
        self.fixture.require_cookie(true);
        let info = self.download("/start", 90);
        self.fixture.require_cookie(false);
        if info?.title != "Diagnostic video" { Err("the title is wrong".into()) } else { Ok(()) }
    }

    /// yt-dlp must recognize and fetch a video without help from other parts.
    fn engine(&self) -> Check {
        let (guard, cancel) = (Arc::new(NetworkGuard::for_fixture(self.fixture.port())), CancellationToken::new());
        let engine = YtDlp { guard: &guard, proxy: None, cancel: &cancel };
        let info = engine.extract(&self.fixture.link("/redirect-to-sample"), &vec![], &|_| {})?;
        let choice = choose(&[Format::read(&info).ok_or("the video has no address")?], 0).ok_or("no format")?;
        let target = tempfile::tempdir_in(self.root)?;
        let file = engine.download(&choice, &[], target.path(), &|_| {})?;
        if fs::read(file)? == fs::read(self.root.join("sample.mp4"))? { Ok(()) } else { Err("the downloaded bytes differ".into()) }
    }
}

fn check_validation(root: &Path) -> Check {
    let cancel = CancellationToken::new();
    if validator::validate(&root.join("sample.mp4"), &cancel)? != 90 {
        return Err("the height is wrong".into());
    }
    let fake = root.join("fake.mp4");
    fs::write(&fake, "<html>This is not a video</html>")?;
    match validator::validate(&fake, &cancel) {
        Err(error) if error.code == ErrorCode::FormatUnavailable => Ok(()),
        _ => Err("a fake video was accepted".into()),
    }
}

fn check_large_file(root: &Path) -> Check {
    let large = root.join("large.mp4");
    fs::copy(root.join("sample.mp4"), &large)?;
    File::options().write(true).open(&large)?.set_len((1 << 31) + 1)?;
    let result = validator::validate(&large, &CancellationToken::new());
    fs::remove_file(&large)?;
    Ok(result.map(drop)?)
}

/// Uses invented domains; a real malicious address is never contacted.
fn check_threat_filter() -> Check {
    let list: String = std::iter::once("# Title: HaGeZi's Threat Intelligence Feeds - diagnostic fixture\n".to_owned())
        .chain((0..60).map(|number| format!("blocked-{number}.example\n"))).collect();
    let guard = SiteGuard::with_list(list).ok_or("the list was not read")?;
    guard.ensure_allowed("allowed.example")?;
    match guard.ensure_allowed("www.blocked-1.example") {
        Err(error) if error.code == ErrorCode::SiteBlocked => Ok(()),
        _ => Err("a listed site was not blocked".into()),
    }
}
