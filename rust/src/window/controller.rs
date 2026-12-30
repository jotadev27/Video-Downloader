//! React to the user and keep the window truthful.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use image::RgbaImage;
use slint::{ComponentHandle, ModelRc, SharedString, Timer, TimerMode, VecModel, Weak};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::generated::{Dialog, MainWindow, Outcome};
use super::{cover, present};
use video_downloader::app::{Application, Settings};
use video_downloader::domain::links::proxy_url;
use video_downloader::domain::progress::ProgressPresenter;
use video_downloader::domain::text::display_text;
use video_downloader::domain::{AppError, ErrorCode, Result, VideoInfo};

const LONGEST_LINK: usize = 4096;

/// What a download needs, kept so it can be tried again.
#[derive(Clone)]
pub(super) struct Request {
    pub link: String,
    pub title: SharedString,
    pub height: u32,
}

#[derive(Default)]
pub(super) struct State {
    pub settings: Settings,
    pub link: String,
    pub video: Option<VideoInfo>,
    pub request: Option<Request>,
    pub saved: Option<PathBuf>,
    pub cover: Option<Rc<RgbaImage>>,
    /// Present while a download runs.
    pub download: Option<CancellationToken>,
    pub inspection: Option<CancellationToken>,
    pub presenter: ProgressPresenter,
}

pub struct Controller {
    window: Weak<MainWindow>,
    pub(super) application: Application,
    pub(super) state: RefCell<State>,
    stage_timer: Timer,
    /// Covers that arrive for an older video are ignored.
    generation: Cell<u64>,
    pub(super) closes_after_download: Cell<bool>,
}

/// Run `work` on its own thread and hand its result to the window's thread.
/// The result is None when the work crashed.
pub(super) fn background<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static, done: impl FnOnce(Option<T>) + 'static) {
    let (sender, receiver) = oneshot::channel();
    std::thread::spawn(move || sender.send(work()));
    let _ = slint::spawn_local(async move { done(receiver.await.ok()) });
}

pub(super) fn crashed() -> AppError {
    AppError::new(ErrorCode::Engine, "An unexpected error occurred while processing this source.")
}

impl Controller {
    pub fn new(window: &MainWindow, application: Application) -> Self {
        Self {
            window: window.as_weak(), application, state: RefCell::default(), stage_timer: Timer::default(),
            generation: Cell::default(), closes_after_download: Cell::default(),
        }
    }

    /// Save to a folder without changing the user's preference.
    #[cfg(test)]
    pub fn use_folder(&self, folder: &std::path::Path) {
        self.state.borrow_mut().settings.folder = Some(folder.to_owned());
        self.show_folder();
    }

    pub(super) fn window(&self) -> MainWindow {
        self.window.unwrap()
    }

    /// Load the engine and the threat list while the user finds a link.
    pub fn warm_up(self: &Rc<Self>) {
        let (application, this) = (self.application.clone(), Rc::clone(self));
        background(move || application.engine().warm_up(), move |_| this.update_protection());
    }

    pub(super) fn update_protection(&self) {
        self.window().set_protection(self.application.engine().protection_status().into());
    }

    // ---- Form ----

    /// Forget the inspected video. Editing a link never contacts the site.
    pub fn clear_video(&self) {
        let window = self.window();
        self.generation.set(self.generation.get() + 1);
        {
            let mut state = self.state.borrow_mut();
            state.video = None;
            state.cover = None;
        }
        self.show_cover();
        window.set_has_video(false);
        window.set_error_title("".into());
        window.set_notice_title("".into());
        window.set_hint(present::IDLE_HINT.into());
    }

    /// Pasting never contacts the site. Inspection stays an explicit action.
    pub fn paste(&self) {
        let window = self.window();
        let text = arboard::Clipboard::new().and_then(|mut clipboard| clipboard.get_text()).unwrap_or_default();
        let link: String = text.trim().chars().take(LONGEST_LINK).collect();
        if !link.is_empty() {
            window.invoke_set_link(link.into());
            self.clear_video();
        }
        window.invoke_focus_link();
    }

    pub fn submit(self: &Rc<Self>) {
        if self.state.borrow().video.is_some() { self.download() } else { self.inspect() }
    }

    pub fn inspect(self: &Rc<Self>) {
        if self.state.borrow().inspection.is_some() || self.state.borrow().video.is_some() {
            return;
        }
        let window = self.window();
        let link = match self.application.engine().parse_link(&window.get_link()) {
            Ok(url) => url.to_string(),
            Err(error) => return self.show_error(&error),
        };
        let cancel = CancellationToken::new();
        let proxy = {
            let mut state = self.state.borrow_mut();
            state.link.clone_from(&link);
            state.inspection = Some(cancel.clone());
            state.settings.proxy.clone()
        };
        window.set_error_title("".into());
        window.set_is_inspecting(true);
        window.set_hint(present::inspection_stage(0.0).into());
        let (started, weak) = (Instant::now(), self.window.clone());
        self.stage_timer.start(TimerMode::Repeated, Duration::from_millis(500), move || {
            weak.unwrap().set_hint(present::inspection_stage(started.elapsed().as_secs_f64()).into());
        });
        let (application, this) = (self.application.clone(), Rc::clone(self));
        background(
            move || application.inspect(&link, proxy.as_deref(), &cancel),
            move |result| this.inspected(result.unwrap_or_else(|| Err(crashed()))),
        );
    }

    fn inspected(self: &Rc<Self>, result: Result<VideoInfo>) {
        let window = self.window();
        self.stage_timer.stop();
        self.state.borrow_mut().inspection = None;
        window.set_is_inspecting(false);
        window.set_hint("".into());
        self.update_protection();
        match result {
            Ok(video) => {
                self.show_video(video);
                window.invoke_focus_download();
            }
            Err(error) => self.show_error(&error),
        }
    }

    fn show_video(self: &Rc<Self>, video: VideoInfo) {
        let window = self.window();
        let (link, proxy) = {
            let state = self.state.borrow();
            (state.link.clone(), state.settings.proxy.clone())
        };
        window.set_video(present::video(&video, &link));
        let labels: Vec<SharedString> =
            present::quality_labels(&video.qualities).into_iter().map(SharedString::from).collect();
        window.set_qualities(ModelRc::new(VecModel::from(labels)));
        window.set_quality(0);
        window.set_has_video(true);
        if video.likely_preview {
            window.set_notice_title("This looks like a short preview".into());
            window.set_notice_message(format!(
                "The page only offered a {} clip. Inspect the link again, or copy the link of the page that plays \
                 the full video.", present::duration_text(&video)).into());
        }
        self.state.borrow_mut().video = Some(video.clone());
        let application = self.application.clone();
        self.load_cover(move || application.engine().load_cover(&video, proxy.as_deref()));
    }

    pub(super) fn load_cover(self: &Rc<Self>, load: impl FnOnce() -> Option<RgbaImage> + Send + 'static) {
        let (this, generation) = (Rc::clone(self), self.generation.get());
        background(load, move |image| {
            if let Some(image) = image.flatten()
                && this.generation.get() == generation
            {
                this.state.borrow_mut().cover = Some(Rc::new(image));
                this.show_cover();
            }
        });
    }

    pub(super) fn show_cover(&self) {
        let (window, cover) = (self.window(), self.state.borrow().cover.clone());
        let scale = window.window().scale_factor();
        let fit = |width, height| cover.as_ref().map(|cover| cover::fit(cover, width, height, scale)).unwrap_or_default();
        window.set_small_cover(fit(256.0, 144.0));
        window.set_large_cover(fit(400.0, 225.0));
    }

    fn show_error(&self, error: &AppError) {
        let window = self.window();
        window.set_hint("".into());
        window.set_error_title(error.code.title().into());
        window.set_error_message(display_text(&error.message, error.code.title()).into());
        window.invoke_focus_link();
    }

    /// Return to the empty form.
    pub fn reset(&self) {
        let window = self.window();
        {
            let mut state = self.state.borrow_mut();
            state.request = None;
            state.saved = None;
        }
        window.invoke_set_link("".into());
        self.clear_video();
        window.set_shows_progress(false);
        self.show_folder();
        self.update_protection();
        window.invoke_focus_link();
    }

    // ---- Questions ----

    pub fn ask_to_cancel(&self) {
        if self.state.borrow().download.is_some() {
            self.window().set_dialog(Dialog::CancelDownload);
        }
    }

    /// The user confirmed the open question. Files are removed before returning.
    pub fn confirm(&self) {
        let window = self.window();
        self.closes_after_download.set(window.get_dialog() == Dialog::CloseWindow);
        window.set_dialog(Dialog::None);
        if let Some(cancel) = &self.state.borrow().download {
            window.set_outcome(Outcome::Cancelling);
            let mut view = window.get_view();
            view.status = "Cancelling…".into();
            window.set_view(view);
            cancel.cancel();
        }
    }

    pub fn may_close(&self) -> bool {
        let is_downloading = self.state.borrow().download.is_some();
        if is_downloading {
            self.window().set_dialog(Dialog::CloseWindow);
        }
        !is_downloading
    }

    /// Stop everything that still runs after the window closed.
    pub fn finish(&self) {
        let state = self.state.borrow();
        for running in state.inspection.iter().chain(&state.download) {
            running.cancel();
        }
    }

    // ---- Settings ----

    fn show_folder(&self) {
        let folder = self.state.borrow().settings.download_folder();
        self.window().set_folder(present::short_path(&folder).into());
    }

    pub fn open_settings(&self) {
        let (window, state) = (self.window(), self.state.borrow());
        window.set_new_folder(state.settings.download_folder().to_string_lossy().as_ref().into());
        window.set_new_proxy(state.settings.proxy.as_deref().unwrap_or_default().into());
        window.set_settings_error("".into());
        window.set_dialog(Dialog::Settings);
    }

    pub fn browse(&self) {
        let (window, folder) = (self.window.clone(), self.window().get_new_folder().to_string());
        background(
            move || rfd::FileDialog::new().set_title("Choose download folder").set_directory(folder).pick_folder(),
            move |folder| {
                if let (Some(folder), Some(window)) = (folder.flatten(), window.upgrade()) {
                    window.set_new_folder(folder.to_string_lossy().as_ref().into());
                }
            },
        );
    }

    pub fn save_settings(&self) {
        let window = self.window();
        let proxy = match proxy_url(&window.get_new_proxy()) {
            Ok(proxy) => proxy,
            Err(message) => return window.set_settings_error(message.into()),
        };
        let folder = PathBuf::from(window.get_new_folder().as_str());
        let has_new_proxy = {
            let mut state = self.state.borrow_mut();
            if state.settings.set_download_folder(&folder).is_err() {
                return window.set_settings_error("The settings could not be saved.".into());
            }
            std::mem::replace(&mut state.settings.proxy, proxy.clone()) != proxy
        };
        window.set_dialog(Dialog::None);
        self.show_folder();
        if has_new_proxy {
            // The video was inspected through another connection.
            self.clear_video();
        }
    }
}
