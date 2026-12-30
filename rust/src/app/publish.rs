//! Keep unfinished files apart and never replace a file of the user.

use std::fs::{self, OpenOptions};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use tempfile::TempDir;

use crate::domain::{AppError, ErrorCode, Result};
use crate::runtime::remove_folder;

const EXTENSIONS: [&str; 7] = ["mp4", "mkv", "webm", "mov", "avi", "m4v", "ts"];

fn storage(message: &str) -> AppError {
    AppError::new(ErrorCode::Storage, message)
}

/// A hidden folder next to the final file. It disappears when dropped.
pub struct Staging(Option<TempDir>);

impl Staging {
    pub fn create(target: &Path) -> Result<Self> {
        let failed = |_| storage("The download folder could not be created or is not writable.");
        fs::create_dir_all(target).map_err(failed)?;
        tempfile::Builder::new().prefix(".videodownloader-download-").tempdir_in(target)
            .map(|folder| Self(Some(folder))).map_err(failed)
    }

    pub fn path(&self) -> &Path {
        self.0.as_ref().map(TempDir::path).unwrap_or(Path::new(""))
    }

    /// Accept only a regular video file that stayed inside this folder.
    pub fn accept(&self, file: &Path) -> Result<()> {
        let is_inside = file.parent() == Some(self.path());
        let is_regular = fs::symlink_metadata(file).is_ok_and(|data| data.is_file());
        let extension = file.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
        if is_inside && is_regular && EXTENSIONS.contains(&extension.as_str()) {
            Ok(())
        } else {
            Err(storage("The download did not produce a safe video file."))
        }
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        // A virus scanner may still hold the last file for a moment.
        let _ = self.0.take().map(remove_folder);
    }
}

/// Move a verified file to `target`, adding a number when the name is taken.
pub fn publish(file: &Path, target: &Path) -> Result<PathBuf> {
    let part = |value: Option<&std::ffi::OsStr>| value.unwrap_or_default().to_string_lossy().into_owned();
    let (stem, extension) = (part(file.file_stem()), part(file.extension()));
    for index in 0..1000 {
        let suffix = if index == 0 { String::new() } else { format!(" ({index})") };
        let destination = target.join(format!("{stem}{suffix}.{extension}"));
        // Reserving the name first means that no other file can be replaced.
        match OpenOptions::new().write(true).create_new(true).open(&destination) {
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(_) => break,
        }
        if fs::rename(file, &destination).is_ok() {
            return Ok(destination);
        }
        let _ = fs::remove_file(&destination);
        break;
    }
    Err(storage("The validated video could not be saved."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_files_are_never_replaced() {
        let target = tempfile::tempdir().unwrap();
        fs::write(target.path().join("Film.mp4"), "mine").unwrap();
        for expected in ["Film (1).mp4", "Film (2).mp4"] {
            let staging = Staging::create(target.path()).unwrap();
            let file = staging.path().join("Film.mp4");
            fs::write(&file, expected).unwrap();
            staging.accept(&file).unwrap();
            assert_eq!(publish(&file, target.path()).unwrap(), target.path().join(expected));
        }
        assert_eq!(fs::read_to_string(target.path().join("Film.mp4")).unwrap(), "mine");
        assert_eq!(fs::read_dir(target.path()).unwrap().count(), 3, "staging folders must disappear");
    }

    #[test]
    fn other_files_are_refused() {
        let target = tempfile::tempdir().unwrap();
        let staging = Staging::create(target.path()).unwrap();
        let program = staging.path().join("video.exe");
        fs::write(&program, "x").unwrap();
        let outside = target.path().join("video.mp4");
        fs::write(&outside, "x").unwrap();
        assert!(staging.accept(&program).is_err() && staging.accept(&outside).is_err());
        assert!(staging.accept(&staging.path().join("missing.mp4")).is_err());
    }
}
