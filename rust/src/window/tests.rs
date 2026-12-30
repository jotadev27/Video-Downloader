//! Drive the real window, without a screen, against a local web server.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use slint::platform::software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType};
use slint::platform::{EventLoopProxy, Platform, WindowAdapter};
use slint::{ComponentHandle, Model, PhysicalSize, PlatformError};

use super::connect;
use super::controller::Controller;
use super::generated::{Dialog, MainWindow, Outcome};
use video_downloader::app::Application;
use video_downloader::diagnostics::fixture::Fixture;
use video_downloader::diagnostics::generate_media;
use video_downloader::engine::VideoEngine;
use video_downloader::guard::NetworkGuard;

type Task = Box<dyn FnOnce() + Send>;

struct Headless {
    window: Rc<MinimalSoftwareWindow>,
    tasks: mpsc::Sender<Task>,
    started: Instant,
}

struct Proxy(mpsc::Sender<Task>);

impl EventLoopProxy for Proxy {
    fn quit_event_loop(&self) -> Result<(), slint::EventLoopError> {
        Ok(())
    }

    fn invoke_from_event_loop(&self, task: Task) -> Result<(), slint::EventLoopError> {
        self.0.send(task).map_err(|_| slint::EventLoopError::EventLoopTerminated)
    }
}

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.window.clone())
    }

    fn duration_since_start(&self) -> Duration {
        self.started.elapsed()
    }

    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        Some(Box::new(Proxy(self.tasks.clone())))
    }
}

/// The window, its controller and a screen in memory.
struct Desk {
    screen: Rc<MinimalSoftwareWindow>,
    tasks: mpsc::Receiver<Task>,
    window: MainWindow,
    controller: Rc<Controller>,
    pictures: RefCell<u32>,
}

impl Desk {
    fn new(application: Application) -> Self {
        let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        let (sender, tasks) = mpsc::channel();
        slint::platform::set_platform(Box::new(Headless {
            window: Rc::clone(&screen), tasks: sender, started: Instant::now(),
        })).unwrap();
        let window = MainWindow::new().unwrap();
        let controller = connect(&window, application);
        screen.set_size(PhysicalSize::new(1080, 740));
        window.show().unwrap();
        Self { screen, tasks, window, controller, pictures: RefCell::default() }
    }

    fn step(&self) {
        slint::platform::update_timers_and_animations();
        while let Ok(task) = self.tasks.try_recv() {
            task();
        }
    }

    fn wait(&self, what: &str, condition: impl Fn(&MainWindow) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !condition(&self.window) {
            assert!(Instant::now() < deadline, "timed out waiting for: {what}");
            self.step();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Save what the user would see, for visual review.
    fn picture(&self, name: &str) {
        let until = Instant::now() + Duration::from_millis(300);
        while Instant::now() < until {
            self.step();
        }
        let size = self.screen.size();
        let mut pixels = vec![PremultipliedRgbaColor::default(); (size.width * size.height) as usize];
        self.screen.request_redraw();
        self.screen.draw_if_needed(|renderer| { renderer.render(&mut pixels, size.width as usize); });
        let bytes = pixels.iter().flat_map(|pixel| [pixel.red, pixel.green, pixel.blue]).collect();
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/screens");
        std::fs::create_dir_all(&folder).unwrap();
        *self.pictures.borrow_mut() += 1;
        let file = folder.join(format!("{:02}-{name}.png", self.pictures.borrow()));
        image::RgbImage::from_raw(size.width, size.height, bytes).unwrap().save(file).unwrap();
    }

    fn inspect(&self, link: &str) {
        self.window.invoke_set_link(link.into());
        self.window.invoke_edited();
        self.window.invoke_inspect();
        assert!(self.window.get_is_inspecting() || !self.window.get_error_title().is_empty());
        self.wait("the inspection", |window| !window.get_is_inspecting());
    }
}

#[test]
fn a_video_travels_from_link_to_file() {
    let folder = tempfile::tempdir().unwrap();
    generate_media(folder.path()).unwrap();
    let fixture = Fixture::start(folder.path()).unwrap();
    let guard = Arc::new(NetworkGuard::for_fixture(fixture.port()));
    let application = Application::new(Arc::new(VideoEngine::new(guard)));
    let desk = Desk::new(application.clone());
    let window = &desk.window;
    let target = folder.path().join("saved");
    desk.controller.use_folder(&target);
    desk.picture("empty");

    // A wrong link explains itself and contacts nothing.
    desk.inspect("file:///C:/secret.mp4");
    assert_eq!(window.get_error_title(), "Invalid link");
    desk.picture("invalid-link");

    desk.inspect(&fixture.link("/sample.mp4"));
    assert!(window.get_has_video(), "{}", window.get_error_message());
    assert_eq!(window.get_video().title, "sample");
    assert_eq!(window.get_video().duration, "00:02");
    assert_eq!(window.get_qualities().row_count(), 1);
    desk.picture("inspected");

    // Editing the link forgets the inspected video.
    window.invoke_edited();
    assert!(!window.get_has_video());
    window.invoke_inspect();
    desk.wait("the inspection", |window| window.get_has_video());

    window.invoke_download();
    assert!(window.get_shows_progress());
    assert_eq!(window.get_view().heading, "Preparing");
    desk.wait("the download", |window| window.get_outcome() == Outcome::Completed);
    let saved = target.join("sample.mp4");
    assert_eq!(std::fs::read(&saved).unwrap(), std::fs::read(folder.path().join("sample.mp4")).unwrap());
    desk.wait("the frame used as cover", |window| window.get_large_cover().size().width > 0);
    desk.picture("completed");

    window.invoke_new_link();
    assert!(!window.get_shows_progress() && window.get_link().is_empty());

    // A failed download can be tried again.
    desk.inspect(&fixture.link("/playlist.m3u8"));
    assert!(window.get_has_video(), "{}", window.get_error_message());
    std::fs::rename(folder.path().join("key.bin"), folder.path().join("lost.bin")).unwrap();
    window.invoke_download();
    desk.wait("the failure", |window| window.get_outcome() == Outcome::Failed);
    assert!(window.get_can_retry() && !window.get_view().status.is_empty());
    desk.picture("failed");
    assert_eq!(std::fs::read_dir(&target).unwrap().count(), 1, "a failed download must leave nothing");
    std::fs::rename(folder.path().join("lost.bin"), folder.path().join("key.bin")).unwrap();
    window.invoke_retry();
    desk.wait("the second attempt", |window| window.get_outcome() != Outcome::Running);
    assert!(window.get_outcome() == Outcome::Completed, "{}", window.get_view().status);

    // Closing during a download asks first.
    window.invoke_new_link();
    assert!(desk.controller.may_close());
    desk.inspect(&fixture.link("/sample.mp4"));
    fixture.set_delay(2000);
    window.invoke_download();
    assert!(!desk.controller.may_close());
    assert!(window.get_dialog() == Dialog::CloseWindow);
    desk.picture("close-question");
    window.set_dialog(Dialog::None);
    window.invoke_cancel();
    window.invoke_confirmed();
    desk.wait("the cancellation", |window| !window.get_shows_progress());
    assert!(std::fs::read_dir(&target).unwrap().flatten().all(|entry| entry.path().is_file()));

    window.invoke_open_settings();
    desk.picture("settings");
    window.set_new_proxy("ftp://example.com".into());
    window.invoke_save_settings();
    assert!(!window.get_settings_error().is_empty());
    window.set_dialog(Dialog::None);
    application.engine().shut_down();
}
