//! Follow one download from the button to the saved file.

use std::rc::Rc;
use std::time::Instant;

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::controller::{Controller, Request, background, crashed};
use super::generated::{Dialog, DownloadView, Outcome};
use super::present;
use video_downloader::domain::progress::ProgressPresenter;
use video_downloader::domain::text::display_text;
use video_downloader::domain::{DownloadProgress, DownloadResult, ProgressState, Result};
use video_downloader::media::covers;
use video_downloader::runtime::reveal;

impl Controller {
    pub fn download(self: &Rc<Self>) {
        let window = self.window();
        let request = {
            let state = self.state.borrow();
            let Some(video) = state.video.as_ref().filter(|_| state.download.is_none()) else { return };
            let chosen = usize::try_from(window.get_quality()).unwrap_or(0).min(video.qualities.len() - 1);
            Request {
                link: state.link.clone(), title: display_text(&video.title, "Your video").into(),
                height: video.qualities[chosen].height,
            }
        };
        self.start_download(request);
    }

    pub fn retry(self: &Rc<Self>) {
        let request = self.state.borrow().request.clone();
        if let Some(request) = request {
            self.start_download(request);
        }
    }

    fn start_download(self: &Rc<Self>, request: Request) {
        let window = self.window();
        let cancel = CancellationToken::new();
        // The cover belongs to the download now; clearing the form keeps it.
        let cover = self.state.borrow().cover.clone();
        window.invoke_set_link("".into());
        self.clear_video();
        let (folder, proxy) = {
            let mut state = self.state.borrow_mut();
            state.cover = cover;
            state.request = Some(request.clone());
            state.saved = None;
            state.download = Some(cancel.clone());
            state.presenter = ProgressPresenter::default();
            (state.settings.download_folder(), state.settings.proxy.clone())
        };
        self.show_cover();
        window.set_download_title(request.title);
        window.set_outcome(Outcome::Running);
        window.set_shows_progress(true);
        self.show_progress(&DownloadProgress::phase(ProgressState::Preparing, "Preparing download"));

        let (sender, mut samples) = mpsc::unbounded_channel();
        let this = Rc::clone(self);
        let started = Instant::now();
        let _ = slint::spawn_local(async move {
            while let Some(progress) = samples.recv().await {
                if this.window().get_outcome() == Outcome::Running {
                    this.show_progress_at(&progress, started.elapsed().as_secs_f64());
                }
            }
        });
        let (application, this) = (self.application.clone(), Rc::clone(self));
        background(
            move || {
                application.download(&request.link, &folder, request.height, proxy.as_deref(), &cancel, &|progress| {
                    let _ = sender.send(progress);
                })
            },
            move |result| this.finished(result.unwrap_or_else(|| Err(crashed()))),
        );
    }

    fn show_progress(&self, progress: &DownloadProgress) {
        self.show_progress_at(progress, 0.0);
    }

    fn show_progress_at(&self, progress: &DownloadProgress, now: f64) {
        let heading = match progress.state {
            ProgressState::Preparing => "Preparing",
            ProgressState::Downloading => "Downloading",
            ProgressState::Processing => "Processing",
            ProgressState::Validating => "Validating",
        };
        let mut view = DownloadView {
            heading: heading.into(), is_unknown: true, details: progress.message.into(), ..Default::default()
        };
        if progress.state == ProgressState::Downloading {
            let figures = self.state.borrow_mut().presenter.update(progress, now);
            view.shows_figures = true;
            view.is_unknown = figures.fraction.is_none();
            view.fraction = figures.fraction.unwrap_or(0.0) as f32;
            view.percent = figures.fraction.map(|value| format!("{}%", (value * 100.0) as u32)).unwrap_or_default().into();
            view.speed = figures.speed.into();
            view.downloaded = figures.downloaded.into();
            view.remaining = figures.remaining.into();
        }
        self.window().set_view(view);
    }

    fn finished(self: &Rc<Self>, result: Result<DownloadResult>) {
        let window = self.window();
        let was_cancelled = window.get_outcome() == Outcome::Cancelling;
        self.state.borrow_mut().download = None;
        window.set_dialog(Dialog::None);
        self.update_protection();
        if self.closes_after_download.get() {
            let _ = slint::quit_event_loop();
            return;
        }
        match result {
            _ if was_cancelled => self.reset(),
            Ok(result) => self.show_result(result),
            Err(error) => {
                window.set_can_retry(self.state.borrow().request.is_some());
                window.set_outcome(Outcome::Failed);
                window.set_view(DownloadView {
                    heading: "Failed".into(), details: "Download stopped".into(),
                    status: display_text(&error.message, "Download failed").into(), ..Default::default()
                });
            }
        }
    }

    fn show_result(self: &Rc<Self>, result: DownloadResult) {
        let window = self.window();
        window.set_outcome(Outcome::Completed);
        window.set_view(DownloadView {
            heading: "Completed".into(), percent: "100%".into(), fraction: 1.0,
            details: "Saved · video format verified".into(), status: present::file_text(&result.file_path).into(),
            ..Default::default()
        });
        if !result.quality_matches() {
            window.set_notice_title("Quality changed".into());
            window.set_notice_message(format!(
                "The source delivered {}p instead of {}p. The saved file was not relabeled.",
                result.actual_height, result.requested_height).into());
        }
        window.invoke_focus_result();
        if self.state.borrow().cover.is_none() {
            let path = result.file_path.clone();
            self.load_cover(move || covers::frame_from_file(&path));
        }
        self.state.borrow_mut().saved = Some(result.file_path);
    }

    pub fn open_folder(&self) {
        if let Some(path) = &self.state.borrow().saved {
            reveal(path);
        }
    }
}
