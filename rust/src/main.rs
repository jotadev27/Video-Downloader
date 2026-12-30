//! The desktop window and the command line of VideoDownloader.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![deny(unsafe_code)]

mod window;

use std::process::ExitCode;
use std::sync::Arc;

use video_downloader::app::Application;
use video_downloader::engine::VideoEngine;
use video_downloader::guard::{NetworkGuard, SiteGuard};
use video_downloader::diagnostics;

const HELP: &str = "\
Private video downloader

Usage: VideoDownloader [OPTION]

  --diagnose                Run a local end-to-end self-test
  --update-site-protection  Update the known-malicious-site list
  --version                 Show the version
  --help                    Show this help";

fn main() -> ExitCode {
    let options: Vec<String> = std::env::args().skip(1).collect();
    match options.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => open_window(),
        ["--diagnose"] => if diagnostics::run() { ExitCode::SUCCESS } else { ExitCode::FAILURE },
        ["--update-site-protection"] => match SiteGuard::default().update(None) {
            Ok(()) => {
                println!("Site threat list updated.");
                ExitCode::SUCCESS
            }
            Err(error) => {
                println!("{error}");
                ExitCode::FAILURE
            }
        },
        ["--version"] => {
            println!("VideoDownloader {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        ["--help" | "-h"] => {
            println!("{HELP}");
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("{HELP}");
            ExitCode::from(2)
        }
    }
}

fn open_window() -> ExitCode {
    let guard = Arc::new(NetworkGuard::new(Arc::new(SiteGuard::default())));
    let application = Application::new(Arc::new(VideoEngine::new(guard)));
    let result = window::run(application.clone());
    application.engine().shut_down();
    if result.is_ok() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
