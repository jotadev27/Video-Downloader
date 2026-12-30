//! Recognize a link, choose its main video and download it.

pub mod errors;
pub mod formats;
mod inspect;
pub mod njav;
pub mod ytdlp;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use image::RgbaImage;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::browser::BrowserResolver;
use crate::domain::names::file_stem;
use crate::domain::{AppError, DownloadProgress, ErrorCode, ProgressState, Result, VideoInfo};
use crate::download::{self, mux};
use crate::guard::NetworkGuard;
use crate::media::covers;
use crate::net::{Failure, WebClient};
use crate::runtime::network;

use formats::{Choice, Format, choose};
use ytdlp::YtDlp;

/// Everything learned by an inspection that a download can reuse.
struct Session {
    links: [String; 2],
    proxy: Option<String>,
    formats: Vec<Format>,
    client: WebClient,
    /// Browser cookies, for downloads made by yt-dlp.
    cookies: Vec<String>,
    /// File name without extension.
    name: String,
    /// The source offers one stream, whatever its height.
    single_quality: bool,
}

/// What the user asked to download.
#[derive(Clone, Copy, Debug)]
pub struct Order<'a> {
    pub link: &'a str,
    pub proxy: Option<&'a str>,
    /// 0 accepts any height.
    pub height: u32,
}

/// The only door between the application and the video sources.
pub struct VideoEngine {
    guard: Arc<NetworkGuard>,
    browser: BrowserResolver,
    session: Mutex<Option<Session>>,
}

type Report<'a> = &'a (dyn Fn(DownloadProgress) + Send + Sync);

impl VideoEngine {
    pub fn new(guard: Arc<NetworkGuard>) -> Self {
        Self { browser: BrowserResolver::new(Arc::clone(&guard)), guard, session: Mutex::default() }
    }

    /// Prepare for the first link. Uses no network.
    pub fn warm_up(&self) {
        self.guard.sites().preload();
        crate::runtime::remove_abandoned_folders();
        ytdlp::warm_up();
    }

    pub fn protection_status(&self) -> &'static str {
        self.guard.sites().status()
    }

    /// Close every helper and erase their temporary data.
    pub fn shut_down(&self) {
        self.browser.shut_down();
    }

    /// Validate the text of a link without contacting anything.
    ///
    /// # Errors
    /// Explains what is wrong with the link.
    pub fn parse_link(&self, link: &str) -> Result<Url> {
        self.guard.parse(link)
    }

    fn prepare(&self, link: &str, proxy: Option<&str>) -> Result<()> {
        if !self.guard.is_fixture() {
            self.guard.sites().prepare(proxy);
        }
        self.guard.check(link).map(drop)
    }

    /// Find the main video of a link and its qualities.
    ///
    /// # Errors
    /// Explains why the link has no downloadable video.
    pub fn inspect(&self, link: &str, proxy: Option<&str>, cancel: &CancellationToken) -> Result<VideoInfo> {
        self.prepare(link, proxy)?;
        self.remembered().take();
        let found = inspect::Inspection { engine: self, link, proxy, cancel }.run();
        self.browser.release();
        let (info, session) = found?;
        *self.remembered() = Some(session);
        Ok(info)
    }

    fn remembered(&self) -> std::sync::MutexGuard<'_, Option<Session>> {
        self.session.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Load the cover of an inspected video.
    pub fn load_cover(&self, info: &VideoInfo, proxy: Option<&str>) -> Option<RgbaImage> {
        if info.covers.is_empty() {
            return None;
        }
        // The inspected session already has open connections and cookies.
        let client = self.remembered().as_ref().map(|session| session.client.clone());
        let client = client.or_else(|| WebClient::new(Arc::clone(&self.guard), proxy).ok())?;
        covers::load_cover(&client, &info.covers, &info.webpage_url)
    }

    /// Download the ordered quality into `folder` and return the file.
    ///
    /// # Errors
    /// Explains why the download stopped. The folder may contain partial files.
    pub fn download(&self, order: Order, folder: &Path, cancel: &CancellationToken, report: Report) -> Result<PathBuf> {
        self.prepare(order.link, order.proxy)?;
        report(DownloadProgress::phase(ProgressState::Preparing, "Preparing download"));
        let matches = |session: &Session| {
            session.links.iter().any(|known| known == order.link) && session.proxy.as_deref() == order.proxy
        };
        let known = self.remembered().take().filter(matches);
        let was_known = known.is_some();
        let session = match known {
            Some(session) => session,
            None => self.fresh_session(order, cancel)?,
        };
        match self.fetch(&session, order, folder, cancel, report) {
            // The address expired since the inspection. Ask for a new one, once.
            Err(Refusal { error, is_expired: true }) if was_known && error.code != ErrorCode::Cancelled => {
                drop(session);
                report(DownloadProgress::phase(ProgressState::Preparing, "Refreshing video session"));
                let session = self.fresh_session(order, cancel)?;
                self.fetch(&session, order, folder, cancel, report).map_err(|refusal| refusal.error)
            }
            result => result.map_err(|refusal| refusal.error),
        }
    }

    fn fresh_session(&self, order: Order, cancel: &CancellationToken) -> Result<Session> {
        self.inspect(order.link, order.proxy, cancel)?;
        self.remembered().take()
            .ok_or_else(|| AppError::new(ErrorCode::Engine, "The download could not be completed."))
    }

    fn fetch(
        &self, session: &Session, order: Order, folder: &Path, cancel: &CancellationToken, report: Report,
    ) -> std::result::Result<PathBuf, Refusal> {
        let height = if session.single_quality { 0 } else { order.height };
        let choice = choose(&session.formats, height).ok_or_else(|| AppError::new(ErrorCode::FormatUnavailable,
            "The selected quality is no longer available. Inspect the link again."))?;
        let file = match self.fetch_directly(session, &choice, folder, cancel, report) {
            Ok(file) => file,
            Err(Failure::App(error)) => return Err(error.into()),
            // Some servers only accept a browser's connection. yt-dlp can
            // present itself as one.
            Err(failure) => {
                let engine = YtDlp { guard: &self.guard, proxy: order.proxy, cancel };
                match engine.download(&choice, &session.cookies, folder, report) {
                    Ok(file) => file,
                    Err(error) => {
                        let is_expired = failure.is_rejection()
                            || matches!(error.code, ErrorCode::VerificationRequired | ErrorCode::AccessRequired);
                        return Err(Refusal { error, is_expired });
                    }
                }
            }
        };
        let extension = file.extension().unwrap_or("mp4".as_ref()).to_string_lossy().into_owned();
        let target = folder.join(format!("{}.{extension}", session.name));
        std::fs::rename(&file, &target).map_err(|_| AppError::new(ErrorCode::Storage,
            "The file could not be saved. Check free space and folder permissions."))?;
        Ok(target)
    }

    fn fetch_directly(
        &self, session: &Session, choice: &Choice, folder: &Path, cancel: &CancellationToken, report: Report,
    ) -> std::result::Result<PathBuf, Failure> {
        let tracks = choice.tracks().ok_or(Failure::Transport)?;
        let stored = network().block_on(download::fetch_tracks(&session.client, &tracks, folder, cancel, report))?;
        report(DownloadProgress::phase(ProgressState::Processing, "Finalizing file"));
        Ok(mux::join(&stored, choice.extension(), folder, cancel)?)
    }
}

/// Why a download attempt stopped.
struct Refusal {
    error: AppError,
    /// A new inspection may obtain a valid address.
    is_expired: bool,
}

impl From<AppError> for Refusal {
    fn from(error: AppError) -> Self {
        Self { error, is_expired: false }
    }
}

fn session_name(title: &str, id: Option<&str>) -> String {
    match id {
        Some(id) => file_stem(&format!("{} [{id}]", file_stem(title))),
        None => file_stem(title),
    }
}
