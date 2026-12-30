//! Start and stop one private Firefox.

use std::io::{BufRead, BufReader};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use std::{fs, thread};

use sha2::{Digest, Sha256};
use tempfile::TempDir;

use super::{profile, verification};
use crate::domain::{AppError, ErrorCode, Result};
use crate::runtime::{find_tool, hidden_command, remove_folder, stop_tree, temporary_folder};

static AD_BLOCKER: &[u8] = include_bytes!("../../../src/video_downloader/assets/ublock-origin-lite.xpi");
const AD_BLOCKER_SHA256: [u8; 32] = [
    0xe9, 0x63, 0xeb, 0xbe, 0xfd, 0x12, 0xae, 0x36, 0xd8, 0x91, 0x39, 0x3f, 0xf6, 0x19, 0x40, 0xb8,
    0xd9, 0x4b, 0x60, 0x5c, 0x2a, 0x85, 0x10, 0xd3, 0x74, 0x9a, 0xff, 0xf1, 0x76, 0xd7, 0xad, 0x7a,
];

/// A running browser with a disposable profile.
pub struct Firefox {
    process: Child,
    folder: Option<TempDir>,
    port: u16,
}

impl Firefox {
    pub fn start() -> Result<Self> {
        let program = find_tool("firefox")
            .ok_or_else(|| verification("Firefox is missing. Restore the complete application package. [BROWSER_MISSING]"))?;
        if Sha256::digest(AD_BLOCKER)[..] != AD_BLOCKER_SHA256 {
            return Err(verification("The ad blocker is damaged. Restore the application. [BLOCKER_MISSING]"));
        }
        let failed = |_| verification("Firefox could not start. Run --diagnose from a terminal. [BROWSER_STARTUP]");
        let folder = temporary_folder("videodownloader-firefox-").map_err(failed)?;
        let home = folder.path().join("profile");
        fs::create_dir(&home).and_then(|()| profile::write_preferences(&home)).map_err(failed)?;
        fs::write(folder.path().join("ublock-origin-lite.xpi"), AD_BLOCKER).map_err(failed)?;
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).and_then(|listener| listener.local_addr()).map_err(failed)?.port();
        let mut command = command(&program, &home, port)?;
        command.env_clear().envs(profile::environment(&home).map_err(failed)?)
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
        let process = command.spawn().map_err(failed)?;
        let mut browser = Self { process, folder: Some(folder), port };
        browser.wait_until_ready()?;
        Ok(browser)
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Path of the ad blocker as the browser sees it.
    pub fn extension(&self) -> PathBuf {
        if cfg!(target_os = "linux") {
            return "/tmp/videodownloader-addon.xpi".into();
        }
        self.folder.as_ref().map(|folder| folder.path().join("ublock-origin-lite.xpi")).unwrap_or_default()
    }

    fn wait_until_ready(&mut self) -> Result<()> {
        let (sender, reasons) = mpsc::channel();
        if let Some(errors) = self.process.stderr.take() {
            // Keep reading so the pipe never fills. Only the kind of failure is
            // kept, never paths, addresses or page data.
            thread::spawn(move || {
                for line in BufReader::new(errors).split(b'\n').map_while(std::result::Result::ok) {
                    if let Some(reason) = startup_failure(&String::from_utf8_lossy(&line)) {
                        let _ = sender.send(reason);
                    }
                }
            });
        }
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, self.port));
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline && matches!(self.process.try_wait(), Ok(None)) {
            if TcpStream::connect_timeout(&address, Duration::from_millis(250)).is_ok() {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(50));
        }
        Err(verification(reasons.recv_timeout(Duration::from_millis(500))
            .unwrap_or("Firefox could not start. Run --diagnose from a terminal. [BROWSER_STARTUP]")))
    }

    /// Stop the browser and erase everything it stored.
    pub fn close(mut self) -> Result<()> {
        self.erase()
    }

    fn erase(&mut self) -> Result<()> {
        stop_tree(&mut self.process);
        match self.folder.take().map(remove_folder) {
            Some(Err(_)) => Err(AppError::new(ErrorCode::Storage,
                "The temporary browser profile could not be removed. [PROFILE_CLEANUP]")),
            _ => Ok(()),
        }
    }
}

impl Drop for Firefox {
    fn drop(&mut self) {
        let _ = self.erase();
    }
}

fn startup_failure(line: &str) -> Option<&'static str> {
    let line = line.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| line.contains(word));
    if has(&["operation not permitted", "permission denied", "creating new namespace", "user namespaces"]) {
        Some("The system blocked the browser sandbox. Run --diagnose from a terminal. \
              The app will not disable browser isolation. [BROWSER_SANDBOX]")
    } else if has(&["error while loading shared", "symbol lookup", "version `glibc", "couldn't load xpcom"]) {
        Some("A browser component could not load. Restore the complete application package. [BROWSER_DEPENDENCY]")
    } else {
        None
    }
}

#[cfg(not(target_os = "linux"))]
fn command(program: &Path, home: &Path, port: u16) -> Result<Command> {
    let mut command = hidden_command(program);
    command.args(["--headless", "--no-remote", "--profile"]).arg(home)
        .args(["--remote-debugging-port", &port.to_string(), "about:blank"]);
    Ok(command)
}

/// On Linux the browser runs inside Bubblewrap and cannot see the user's files.
#[cfg(target_os = "linux")]
fn command(program: &Path, home: &Path, port: u16) -> Result<Command> {
    const PROFILE: &str = "/tmp/videodownloader-profile";
    const BROWSER: &str = "/opt/videodownloader-browser";
    // Distribution binaries can carry a required AppArmor profile (Ubuntu).
    let system = PathBuf::from("/usr/bin/bwrap");
    let sandbox = if system.is_file() { Some(system) } else { find_tool("bwrap") }
        .ok_or_else(|| verification("Secure Firefox verification requires bubblewrap on Linux."))?;
    let program = fs::canonicalize(program).unwrap_or_else(|_| program.to_owned());
    let folder = program.parent().unwrap_or(Path::new("/"));
    let extension = home.with_file_name("ublock-origin-lite.xpi");
    let mut command = hidden_command(&sandbox);
    command.args(["--die-with-parent", "--new-session", "--unshare-all", "--share-net", "--ro-bind", "/", "/",
        "--proc", "/proc", "--dev", "/dev"]);
    for hidden in ["/tmp", "/home", "/root", "/media", "/mnt", "/run/media", "/run/user", "/opt"] {
        if Path::new(hidden).exists() {
            command.args(["--tmpfs", hidden]);
        }
    }
    command.arg("--ro-bind").arg(folder).arg(BROWSER).arg("--bind").arg(home).arg(PROFILE)
        .arg("--ro-bind").arg(extension).arg("/tmp/videodownloader-addon.xpi");
    for (name, folder) in [("HOME", ""), ("XDG_CACHE_HOME", "/cache"), ("XDG_CONFIG_HOME", "/config"),
        ("XDG_DATA_HOME", "/data"), ("XDG_RUNTIME_DIR", "/runtime"), ("TMPDIR", "/tmp")] {
        command.args(["--setenv", name, &format!("{PROFILE}{folder}")]);
    }
    command.arg("--").arg(Path::new(BROWSER).join(program.file_name().unwrap_or_default()))
        .args(["--headless", "--no-remote", "--profile", PROFILE, "--remote-debugging-port", &port.to_string(), "about:blank"]);
    Ok(command)
}
