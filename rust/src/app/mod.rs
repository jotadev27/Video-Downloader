//! What the user can do, independent of the window.

mod publish;
mod settings;

use std::path::Path;
use std::sync::Arc;

use tokio_util::sync::CancellationToken;

pub use settings::Settings;

use crate::domain::links::proxy_url;
use crate::domain::{AppError, DownloadProgress, DownloadResult, ErrorCode, ProgressState, Result, VideoInfo};
use crate::engine::{Order, VideoEngine};
use crate::media::validator;

fn invalid(message: &'static str) -> AppError {
    AppError::new(ErrorCode::InvalidLink, message)
}

/// The use cases of the application.
#[derive(Clone)]
pub struct Application {
    engine: Arc<VideoEngine>,
}

impl Application {
    pub fn new(engine: Arc<VideoEngine>) -> Self {
        Self { engine }
    }

    pub fn engine(&self) -> &VideoEngine {
        &self.engine
    }

    /// Find out which video a link leads to.
    ///
    /// # Errors
    /// Explains why nothing can be downloaded.
    pub fn inspect(&self, link: &str, proxy: Option<&str>, cancel: &CancellationToken) -> Result<VideoInfo> {
        let url = self.engine.parse_link(link)?;
        let proxy = proxy_url(proxy.unwrap_or_default()).map_err(invalid)?;
        let info = self.engine.inspect(url.as_str(), proxy.as_deref(), cancel)?;
        if info.qualities.is_empty() {
            return Err(AppError::new(ErrorCode::FormatUnavailable,
                "The source did not report any downloadable video formats."));
        }
        Ok(info)
    }

    /// Download, verify and only then save a video in `target`.
    ///
    /// # Errors
    /// Nothing remains in `target` when the download fails or is cancelled.
    pub fn download(
        &self, link: &str, target: &Path, height: u32, proxy: Option<&str>, cancel: &CancellationToken,
        report: &(dyn Fn(DownloadProgress) + Send + Sync),
    ) -> Result<DownloadResult> {
        let url = self.engine.parse_link(link)?;
        let proxy = proxy_url(proxy.unwrap_or_default()).map_err(invalid)?;
        self.save(Order { link: url.as_str(), proxy: proxy.as_deref(), height }, target, cancel, report)
    }

    fn save(
        &self, order: Order, target: &Path, cancel: &CancellationToken, report: &(dyn Fn(DownloadProgress) + Send + Sync),
    ) -> Result<DownloadResult> {
        let staging = publish::Staging::create(target)?;
        if !validator::is_available() {
            return Err(AppError::new(ErrorCode::Engine, "FFprobe is missing. Restore the complete application package."));
        }
        report(DownloadProgress::phase(ProgressState::Preparing, "Checking site protection"));
        let file = self.engine.download(order, staging.path(), cancel, report)?;
        staging.accept(&file)?;
        report(DownloadProgress::phase(ProgressState::Validating, "Validating video format"));
        let actual_height = validator::validate(&file, cancel)?;
        if cancel.is_cancelled() {
            return Err(AppError::cancelled());
        }
        let file_path = publish::publish(&file, target)?;
        Ok(DownloadResult { file_path, actual_height, requested_height: order.height })
    }
}
