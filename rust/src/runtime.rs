//! Locate portable tools and keep helper processes out of the user's way.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;
use std::{env, fs, io, thread};

/// The shared runtime for every network operation.
pub fn network() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .thread_name("network")
            .enable_all()
            .build()
            .expect("the system refused to start network threads")
    })
}

/// Root of a released package, which carries its own tools and data.
pub fn bundle_root() -> Option<&'static Path> {
    static ROOT: OnceLock<Option<PathBuf>> = OnceLock::new();
    ROOT.get_or_init(|| {
        if let Some(root) = env::var_os("VIDEODOWNLOADER_BUNDLE_ROOT").filter(|root| !root.is_empty()) {
            return Some(PathBuf::from(root));
        }
        let executable = env::current_exe().ok()?;
        executable.ancestors().skip(1).take(2).find(|folder| folder.join("tools/bin").is_dir()).map(Path::to_owned)
    })
    .as_deref()
}

/// Tools staged for release builds, when running from a source checkout.
fn staged_runtime() -> Option<PathBuf> {
    let executable = env::current_exe().ok()?;
    executable.ancestors().map(|folder| folder.join("build/runtime")).find(|folder| folder.is_dir())
}

/// Find a helper program such as `ffmpeg`.
pub fn find_tool(name: &str) -> Option<PathBuf> {
    let filename = format!("{name}{}", env::consts::EXE_SUFFIX);
    let in_folders = |folders: Vec<PathBuf>| {
        folders.into_iter().filter(|folder| folder.is_absolute())
            .map(|folder| folder.join(&filename)).find(|path| is_program(path))
    };
    if let Some(root) = bundle_root() {
        let tools = root.join("tools");
        return in_folders(vec![tools.join("bin"), tools.join(tool_folder(name))]);
    }
    if let Some(staged) = staged_runtime() {
        let found = in_folders(vec![staged.join("bin"), staged.join(tool_folder(name))]);
        if found.is_some() {
            return found;
        }
    }
    let path = env::var_os("PATH").unwrap_or_default();
    in_folders(env::split_paths(&path).collect()).or_else(|| {
        // Mozilla's Windows installer does not add Firefox to PATH.
        if !(cfg!(windows) && name == "firefox") {
            return None;
        }
        in_folders(["PROGRAMFILES", "PROGRAMFILES(X86)"].iter()
            .filter_map(env::var_os).map(|root| Path::new(&root).join("Mozilla Firefox")).collect())
    })
}

fn tool_folder(name: &str) -> &str {
    if name == "yt-dlp" { "ytdlp" } else { name }
}

#[cfg(unix)]
fn is_program(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).is_ok_and(|data| data.is_file() && data.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_program(path: &Path) -> bool {
    path.is_file()
}

/// Prepare a command that never opens a console window.
pub fn hidden_command(program: &Path) -> Command {
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// End a program together with everything it started.
pub fn stop_tree(process: &mut std::process::Child) {
    if matches!(process.try_wait(), Ok(Some(_))) {
        return;
    }
    #[cfg(windows)]
    {
        // Ending only the parent leaves children holding files open.
        let _ = hidden_command(Path::new("taskkill"))
            .args(["/PID", &process.id().to_string(), "/T", "/F"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    let _ = process.kill();
    let _ = process.wait();
}

/// Folder for settings and downloads of a portable package.
pub fn portable_data() -> Option<PathBuf> {
    bundle_root().map(|root| root.join("data"))
}

/// Create a private folder that disappears when dropped.
pub fn temporary_folder(prefix: &str) -> io::Result<tempfile::TempDir> {
    let builder = &mut tempfile::Builder::new();
    let builder = builder.prefix(prefix);
    match portable_data() {
        Some(data) => {
            let folder = data.join("tmp");
            fs::create_dir_all(&folder)?;
            builder.tempdir_in(folder)
        }
        None => builder.tempdir(),
    }
}

/// Erase private folders that a crash or a power cut left behind.
pub fn remove_abandoned_folders() {
    let folder = portable_data().map_or_else(env::temp_dir, |data| data.join("tmp"));
    remove_abandoned_in(&folder, Duration::from_secs(24 * 3600));
}

/// Recent folders may belong to another open window, so they are kept.
fn remove_abandoned_in(folder: &Path, age: Duration) {
    const PREFIXES: [&str; 4] =
        ["videodownloader-firefox-", "videodownloader-engine-", "videodownloader-frame-", "videodownloader-check-"];
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        // Links are not followed: this reads the entry itself.
        let is_old = entry.metadata().is_ok_and(|data| {
            data.is_dir() && data.modified().is_ok_and(|date| date.elapsed().is_ok_and(|elapsed| elapsed >= age))
        });
        if is_old && PREFIXES.iter().any(|prefix| name.starts_with(prefix)) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// Remove a folder even while a closing program or a scanner still holds a file.
pub fn remove_folder(folder: tempfile::TempDir) -> io::Result<()> {
    let path = folder.keep();
    // The verbatim form lifts the 260 character limit on Windows.
    let target = fs::canonicalize(&path).unwrap_or(path);
    for attempt in 0.. {
        match fs::remove_dir_all(&target) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) if attempt == 30 => return Err(error),
            Err(_) => thread::sleep(Duration::from_millis(100)),
        }
    }
    Ok(())
}

/// Show a file in the system's file manager.
pub fn reveal(path: &Path) {
    #[cfg(windows)]
    let result = {
        use std::os::windows::process::CommandExt;
        // Explorer parses its own command line; file names cannot contain quotes.
        Command::new("explorer.exe").raw_arg(format!("/select,\"{}\"", path.display())).spawn()
    };
    #[cfg(not(windows))]
    let result = Command::new("xdg-open").arg(path.parent().unwrap_or(path)).spawn();
    if let Ok(mut process) = result {
        thread::spawn(move || process.wait());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_old_folders_of_this_application_are_erased() {
        let folder = tempfile::tempdir().unwrap();
        for name in ["videodownloader-firefox-abc", "videodownloader-notes", "photos"] {
            fs::create_dir(folder.path().join(name)).unwrap();
            fs::write(folder.path().join(name).join("file"), "x").unwrap();
        }
        remove_abandoned_in(folder.path(), Duration::from_secs(3600));
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 3);
        remove_abandoned_in(folder.path(), Duration::ZERO);
        assert!(!folder.path().join("videodownloader-firefox-abc").exists());
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 2);
    }
}
