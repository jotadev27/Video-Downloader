//! Whole inspections and downloads against a local server that misbehaves.

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use tokio_util::sync::CancellationToken;
use video_downloader::app::Application;
use video_downloader::diagnostics::fixture::Fixture;
use video_downloader::diagnostics::generate_media;
use video_downloader::domain::{DownloadProgress, DownloadResult, ErrorCode, Result, VideoInfo};
use video_downloader::engine::VideoEngine;
use video_downloader::guard::NetworkGuard;

struct Case {
    folder: tempfile::TempDir,
    fixture: Fixture,
    application: Application,
    samples: Mutex<Vec<DownloadProgress>>,
}

impl Case {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        generate_media(folder.path()).unwrap();
        let fixture = Fixture::start(folder.path()).unwrap();
        let guard = Arc::new(NetworkGuard::for_fixture(fixture.port()));
        Self {
            folder, fixture, application: Application::new(Arc::new(VideoEngine::new(guard))), samples: Mutex::default(),
        }
    }

    fn root(&self) -> &Path {
        self.folder.path()
    }

    fn write(&self, name: &str, content: impl AsRef<[u8]>) {
        fs::write(self.root().join(name), content).unwrap();
    }

    /// A video large enough to be split: a real one followed by padding.
    fn write_large(&self, name: &str) -> Vec<u8> {
        let mut data = fs::read(self.root().join("sample.mp4")).unwrap();
        let size = 40 * 1024 * 1024_usize;
        data.extend(u32::try_from(size - data.len()).unwrap().to_be_bytes());
        data.extend(b"free");
        let mut value = 7u32;
        while data.len() < size {
            value = value.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            data.extend(value.to_be_bytes());
        }
        data.truncate(size);
        self.write(name, &data);
        data
    }

    fn inspect(&self, path: &str) -> Result<VideoInfo> {
        self.application.inspect(&self.fixture.link(path), None, &CancellationToken::new())
    }

    fn download(&self, path: &str) -> Result<DownloadResult> {
        self.application.download(&self.fixture.link(path), &self.root().join("saved"), 0, None,
            &CancellationToken::new(), &|sample| self.samples.lock().unwrap().push(sample))
    }
}

impl Drop for Case {
    fn drop(&mut self) {
        self.application.engine().shut_down();
    }
}

#[test]
fn large_files_arrive_intact_despite_broken_connections() {
    let case = Case::new();
    let expected = case.write_large("large.mp4");
    case.inspect("/large.mp4").unwrap();
    let before = case.fixture.media_requests();
    case.fixture.interrupt_next(6);
    let result = case.download("/large.mp4").unwrap();
    assert!(fs::read(&result.file_path).unwrap() == expected, "bytes differ");
    assert!(case.fixture.media_requests() - before >= 10 + 6, "the file must be split and resumed");
    let samples = case.samples.lock().unwrap();
    assert!(samples.iter().filter_map(|sample| sample.total_bytes).all(|total| total == expected.len() as u64));
}

#[test]
fn playlists_survive_interruptions() {
    let case = Case::new();
    case.inspect("/playlist.m3u8").unwrap();
    case.fixture.interrupt_next(2);
    let result = case.download("/playlist.m3u8").unwrap();
    assert_eq!(result.actual_height, 90);
    assert_eq!(result.file_path.extension().unwrap(), "mp4");
}

#[test]
fn a_refused_client_falls_back_and_refreshes() {
    let case = Case::new();
    case.inspect("/sample.mp4").unwrap();
    // The first answers are refused, as when an address has just expired.
    case.fixture.refuse_next(1);
    assert_eq!(case.download("/sample.mp4").unwrap().actual_height, 90);
    // A server that never accepts leaves an explanation and no file.
    case.inspect("/sample.mp4").unwrap();
    case.fixture.refuse_next(1000);
    assert_eq!(case.download("/sample.mp4").unwrap_err().code, ErrorCode::VerificationRequired);
    assert_eq!(fs::read_dir(case.root().join("saved")).unwrap().count(), 1);
}

#[test]
fn the_film_wins_over_the_clip_of_its_page() {
    let case = Case::new();
    let segment = |seconds: u32| (0..seconds / 10).map(|n| format!("#EXTINF:10,\nfilm-{n}.ts\n")).collect::<String>();
    case.write("film-360.m3u8", format!("#EXTM3U\n{}#EXT-X-ENDLIST\n", segment(4200)));
    case.write("film.m3u8", "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1,RESOLUTION=640x360\nfilm-360.m3u8\n\
        #EXT-X-STREAM-INF:BANDWIDTH=2,RESOLUTION=1280x720\nfilm-360.m3u8\n");
    // The clip is in the HTML. The film appears only when its script runs.
    case.write("watch.html", "<title>Film</title><meta property='og:image' content='/cover.jpg'>\
        <video src='/sample.mp4' width=100></video><script>setTimeout(() => fetch('/film.m3u8'), 700)</script>");
    let info = case.inspect("/watch.html").unwrap();
    assert_eq!(info.duration_seconds, Some(4200));
    assert_eq!(info.qualities.iter().map(|quality| quality.height).collect::<Vec<_>>(), [720, 360]);
    assert!(!info.likely_preview);
    assert_eq!(info.covers, [case.fixture.link("/cover.jpg")]);
}

#[test]
fn cancelling_leaves_nothing_behind() {
    let case = Case::new();
    case.write_large("large.mp4");
    case.inspect("/large.mp4").unwrap();
    case.fixture.set_delay(300);
    let cancel = CancellationToken::new();
    let target = case.root().join("saved");
    let error = case.application.download(&case.fixture.link("/large.mp4"), &target, 0, None, &cancel, &|sample| {
        if sample.message == "Preparing download" {
            let cancel = cancel.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(500));
                cancel.cancel();
            });
        }
    }).unwrap_err();
    assert_eq!(error.code, ErrorCode::Cancelled);
    assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
}

#[test]
fn live_and_fake_sources_are_explained() {
    let case = Case::new();
    case.write("live.m3u8", "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2,\na.ts\n");
    case.inspect("/live.m3u8").unwrap();
    let error = case.download("/live.m3u8").unwrap_err();
    assert_eq!(error.code, ErrorCode::FormatUnavailable);
    assert!(error.message.contains("Live"), "{error}");
    assert!(matches!(case.inspect("/missing.mp4").unwrap_err().code, ErrorCode::NotFound | ErrorCode::VerificationRequired));
}
