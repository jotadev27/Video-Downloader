//! Private desktop video downloader.
//!
//! The library holds every rule and every network path; the binary only draws
//! the window. No module here may use `unsafe`.
#![forbid(unsafe_code)]

pub mod app;
pub mod browser;
pub mod diagnostics;
pub mod domain;
pub mod download;
pub mod engine;
pub mod guard;
pub mod media;
pub mod net;
pub mod process;
pub mod runtime;
