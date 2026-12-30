//! Inspect a link and optionally download it, without a window.
//!
//! The link is read from standard input so it never appears in shell history:
//! `cargo run --release --example download -- [folder [height]]`

use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use tokio_util::sync::CancellationToken;
use video_downloader::app::Application;
use video_downloader::engine::VideoEngine;
use video_downloader::guard::{NetworkGuard, SiteGuard};

fn main() {
    let mut link = String::new();
    std::io::stdin().read_line(&mut link).expect("a link");
    let mut arguments = std::env::args().skip(1);
    let folder = arguments.next().map(PathBuf::from);
    let height: Option<u32> = arguments.next().and_then(|value| value.parse().ok());
    let guard = Arc::new(NetworkGuard::new(Arc::new(SiteGuard::default())));
    let application = Application::new(Arc::new(VideoEngine::new(guard)));
    let cancel = CancellationToken::new();

    let started = Instant::now();
    let result = application.inspect(link.trim(), None, &cancel);
    println!("inspected in {:.2?}", started.elapsed());
    match result {
        Err(error) => println!("{:?}: {error}", error.code),
        Ok(info) => {
            println!("{} | {:?} s | preview: {} | covers: {}", info.title, info.duration_seconds, info.likely_preview,
                info.covers.len());
            println!("{}", info.qualities.iter().map(|quality| quality.label()).collect::<Vec<_>>().join(", "));
            let started = Instant::now();
            let cover = application.engine().load_cover(&info, None).map(|image| image.dimensions());
            println!("cover {cover:?} in {:.2?}", started.elapsed());
            if let Some(folder) = folder {
                let height = height.unwrap_or(info.qualities[0].height);
                let started = Instant::now();
                let result = application.download(link.trim(), &folder, height, None, &cancel, &|progress| {
                    print!("\r{:<20} {:>12} B {:>5.1} %  ", progress.message, progress.downloaded_bytes,
                        100.0 * progress.completed_fraction.unwrap_or(0.0));
                    let _ = std::io::stdout().flush();
                });
                println!("\n{result:?}\ndownloaded in {:.2?}", started.elapsed());
            }
        }
    }
    application.engine().shut_down();
}
