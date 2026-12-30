//! Run the official yt-dlp program behind the filter proxy.

use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

use super::errors::explain;
use super::formats::Choice;
use crate::domain::{AppError, DownloadProgress, ErrorCode, ProgressState, Result};
use crate::guard::{FilterProxy, NetworkGuard};
use crate::net::{CONNECTIONS, Headers};
use crate::process::{self, Line, Stopped};
use crate::runtime::{find_tool, hidden_command, remove_folder, temporary_folder};

/// Entries examined when an unknown page contains several videos.
const MAX_PAGE_ENTRIES: usize = 24;
const PROGRESS_MARK: &str = "VDP|";

/// Access to the program with one proxy configuration.
pub struct YtDlp<'a> {
    pub guard: &'a Arc<NetworkGuard>,
    pub proxy: Option<&'a str>,
    pub cancel: &'a CancellationToken,
}

/// What one run needs. Everything it created disappears afterwards.
struct Workspace {
    filter: FilterProxy,
    /// The program unpacks itself here instead of leaving copies behind.
    folder: Option<TempDir>,
}

impl Drop for Workspace {
    fn drop(&mut self) {
        if let Some(folder) = self.folder.take() {
            // Deleting takes a moment and nobody has to wait for it.
            std::thread::spawn(move || remove_folder(folder));
        }
    }
}

/// Load the program once, so the first link does not wait for the disk.
pub fn warm_up() {
    if let (Some(program), Ok(folder)) = (find_tool("yt-dlp"), temporary_folder("videodownloader-engine-")) {
        let mut command = hidden_command(&program);
        command.args(["--ignore-config", "--version"]).env("TEMP", folder.path()).env("TMP", folder.path())
            .env("TMPDIR", folder.path());
        let _ = process::run(command, "", Some(Duration::from_secs(60)), &CancellationToken::new(),
            |_| ControlFlow::Continue(()));
        let _ = remove_folder(folder);
    }
}

impl YtDlp<'_> {
    fn start(&self) -> Result<(Command, Workspace)> {
        let program = find_tool("yt-dlp").ok_or_else(|| {
            AppError::new(ErrorCode::Engine, "The yt-dlp engine is missing. Restore the complete application package.")
        })?;
        let filter = FilterProxy::start(Arc::clone(self.guard), self.proxy).map_err(|_| {
            AppError::new(ErrorCode::Network, "The local network filter could not start.")
        })?;
        let folder = temporary_folder("videodownloader-engine-").map_err(|_| {
            AppError::new(ErrorCode::Storage, "A temporary folder could not be created. Check free space.")
        })?;
        let mut command = hidden_command(&program);
        command.env("TEMP", folder.path()).env("TMP", folder.path()).env("TMPDIR", folder.path())
            .env("YTDLP_NO_PLUGINS", "1")
            .args(["--ignore-config", "--no-cache-dir", "--no-plugin-dirs", "--no-playlist", "--encoding", "utf-8",
                "--impersonate", "firefox", "--socket-timeout", "15", "--retries", "2", "--no-js-runtimes",
                "--proxy", &filter.url()]);
        if let Some(node) = find_tool("node") {
            command.arg("--js-runtimes").arg(format!("node:{}", node.display()));
        }
        if let Some(folder) = find_tool("ffmpeg").as_deref().and_then(Path::parent) {
            command.arg("--ffmpeg-location").arg(folder);
        }
        Ok((command, Workspace { filter, folder: Some(folder) }))
    }

    /// Describe the video of a link. `on_site` hears the name of the supported
    /// site, or "generic", as soon as yt-dlp knows it.
    ///
    /// # Errors
    /// Explains why the link has no downloadable video.
    pub fn extract(&self, link: &str, headers: &Headers, on_site: &dyn Fn(&str)) -> Result<Value> {
        match self.extract_items(link, headers, on_site, &format!("1-{MAX_PAGE_ENTRIES}")) {
            // Only the first video of a known site's list is offered. Resolving
            // the rest of a long list would keep the user waiting.
            Err(None) => self.extract_items(link, headers, &|_| {}, "1").map_err(|error| {
                error.unwrap_or_else(|| explain(""))
            }),
            result => result.map_err(|error| error.unwrap_or_else(|| explain(""))),
        }
    }

    /// Fails with None when a known site started to resolve a whole list.
    fn extract_items(
        &self, link: &str, headers: &Headers, on_site: &dyn Fn(&str), items: &str,
    ) -> std::result::Result<Value, Option<AppError>> {
        let (mut command, workspace) = self.start()?;
        command.args(["-J", "-v", "--playlist-items", items, "-f", "bv*+ba/b/bv*/ba", "--config-locations", "-"]);
        let (mut output, mut errors, mut site) = (String::new(), String::new(), String::new());
        let finished = process::run(command, &private_options(link, headers), Some(Duration::from_secs(90)), self.cancel, |line| {
            match line {
                Line::Out(line) => output += &line,
                Line::Err(line) if line.starts_with("ERROR:") => {
                    errors += &line;
                    errors.push('\n');
                }
                Line::Err(line) => {
                    if let Some(name) = announced_site(&line).filter(|_| site.is_empty()) {
                        site = name.to_owned();
                        on_site(name);
                    }
                    let list = line.starts_with("[download] Downloading item 1 of ") && !line.ends_with(" of 1");
                    if list && items != "1" && site != "generic" {
                        return ControlFlow::Break(());
                    }
                }
            }
            ControlFlow::Continue(())
        });
        match finished {
            Err(Stopped::ByCaller) => Err(None),
            Err(stopped) => Err(Some(stopped.into_app(
                "The source could not be reached. Check the connection or proxy and try again."))),
            Ok(success) => match serde_json::from_str::<Value>(&output) {
                Ok(info) if info.is_object() => Ok(info),
                _ if success => Err(Some(AppError::new(ErrorCode::NotFound, "The source returned no video information."))),
                _ => Err(Some(workspace.filter.refusal().filter(|_| !errors.contains("Unsupported URL")).unwrap_or_else(|| explain(&errors)))),
            },
        }
    }

    /// Let yt-dlp fetch and join the chosen streams.
    ///
    /// # Errors
    /// Explains why the download stopped.
    pub fn download(
        &self, choice: &Choice, cookies: &[String], folder: &Path, report: &(dyn Fn(DownloadProgress) + Send + Sync),
    ) -> Result<PathBuf> {
        let (mut command, _workspace) = self.start()?;
        command.args(["--load-info-json", "-", "-f", choice.selector(), "--merge-output-format", "mp4/mkv", "--no-part",
            "--fragment-retries", "3", "--abort-on-unavailable-fragments", "--hls-prefer-native", "--concurrent-fragments",
            &CONNECTIONS.to_string(), "--postprocessor-args", "ffmpeg_i:-protocol_whitelist file,pipe,crypto,data",
            "--quiet", "--progress", "--newline", "--progress-delta", "0.2", "--progress-template",
            "download:VDP|%(progress.downloaded_bytes)s|%(progress.total_bytes)s|%(progress.speed)s|%(progress.eta)s|%(progress.fragment_index)s|%(progress.fragment_count)s"])
            .arg("-o").arg(folder.join("engine.%(ext)s"));
        let info = choice.for_ytdlp(cookies).to_string();
        let mut errors = String::new();
        let finished = process::run(command, &ascii(&info), None, self.cancel, |line| {
            match line {
                Line::Out(line) => if let Some(progress) = read_progress(&line) { report(progress) },
                Line::Err(line) => if line.starts_with("ERROR:") { errors += &line },
            }
            ControlFlow::Continue(())
        });
        if !finished.map_err(|stopped| stopped.into_app(""))? {
            return Err(explain(&errors));
        }
        std::fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.path())
            .find(|path| path.file_stem().is_some_and(|stem| stem == "engine"))
            .ok_or_else(|| AppError::new(ErrorCode::NotFound, "The source returned no download result."))
    }
}

/// Options sent through standard input. The link and the session would be
/// visible in the list of running programs if they were arguments.
fn private_options(link: &str, headers: &Headers) -> String {
    let quote = |text: &str| format!("'{}'", text.replace('\'', "'\"'\"'"));
    let mut options = String::new();
    for (name, value) in headers {
        let field = format!("{name}:{value}");
        if field.bytes().all(|byte| (0x20..0x7f).contains(&byte)) {
            options += &format!("--add-headers {}\n", quote(&field));
        }
    }
    // Links always start with "http", so none can be read as an option.
    options + &quote(link) + "\n"
}

/// `[youtube] Extracting URL: …` names the site that handles the link.
fn announced_site(line: &str) -> Option<&str> {
    let (name, rest) = line.strip_prefix('[')?.split_once(']')?;
    rest.starts_with(" Extracting URL").then_some(name)
}

/// Standard input uses the system code page; escapes avoid any ambiguity.
fn ascii(json: &str) -> String {
    let mut text = String::with_capacity(json.len());
    for c in json.chars() {
        if c.is_ascii() {
            text.push(c);
        } else {
            for unit in c.encode_utf16(&mut [0; 2]) {
                text += &format!("\\u{unit:04x}");
            }
        }
    }
    text
}

fn read_progress(line: &str) -> Option<DownloadProgress> {
    let values: Vec<Option<f64>> = line.trim_start().strip_prefix(PROGRESS_MARK)?.split('|').map(|value| value.parse().ok()).collect();
    let [bytes, total, speed, eta, piece, pieces] = values[..] else { return None };
    let fraction = match (piece, pieces, bytes, total) {
        (Some(piece), Some(pieces), ..) if pieces > 1.0 => Some(piece / pieces),
        (_, _, Some(bytes), Some(total)) if total > 0.0 => Some(bytes / total),
        _ => None,
    };
    Some(DownloadProgress {
        state: ProgressState::Downloading, message: "Downloading", downloaded_bytes: bytes.unwrap_or(0.0) as u64,
        total_bytes: None, bytes_per_second: speed, eta_seconds: eta, completed_fraction: fraction,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn site_names_are_recognized() {
        assert_eq!(announced_site("[youtube:tab] Extracting URL: https://x"), Some("youtube:tab"));
        assert_eq!(announced_site("[debug] Loaded 1748 extractors"), None);
    }

    #[test]
    fn progress_lines_are_read() {
        let progress = read_progress("VDP|1024|NA|2048.5|7|3|12").unwrap();
        assert_eq!((progress.downloaded_bytes, progress.completed_fraction), (1024, Some(0.25)));
        assert_eq!((progress.bytes_per_second, progress.eta_seconds), (Some(2048.5), Some(7.0)));
        assert!(read_progress("[download] 100%").is_none());
    }

    #[test]
    fn private_options_cannot_be_escaped() {
        let headers = vec![("Cookie".into(), "a='1 --exec".into()), ("Bad".into(), "x\n--exec y".into())];
        assert_eq!(private_options("https://x/'a", &headers),
            "--add-headers 'Cookie:a='\"'\"'1 --exec'\n'https://x/'\"'\"'a'\n");
    }

    #[test]
    fn json_becomes_plain_ascii() {
        assert_eq!(ascii("{\"a\":\"ñ😀\"}"), "{\"a\":\"\\u00f1\\ud83d\\ude00\"}");
    }
}
