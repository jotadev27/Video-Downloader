//! Remember the download folder. The proxy lives only in memory.

use std::path::{Path, PathBuf};
use std::{fs, io};

use crate::runtime::portable_data;

const FOLDER: &str = "download_directory";

/// User preferences. Installed copies share them with earlier versions.
#[derive(Default)]
pub struct Settings {
    pub proxy: Option<String>,
    /// Replaces the stored folder while the application runs.
    pub folder: Option<PathBuf>,
}

impl Settings {
    pub fn download_folder(&self) -> PathBuf {
        if let Some(folder) = &self.folder {
            return folder.clone();
        }
        match portable_data() {
            Some(data) => read_file(&data.join("settings.ini")).map_or_else(|| data.join("downloads"), PathBuf::from),
            None => system::read().map(PathBuf::from)
                .or_else(dirs::download_dir).or_else(dirs::home_dir).unwrap_or_default(),
        }
    }

    /// # Errors
    /// Fails when the preference could not be stored.
    pub fn set_download_folder(&self, folder: &Path) -> io::Result<()> {
        let folder = folder.to_string_lossy();
        match portable_data() {
            Some(data) => {
                fs::create_dir_all(&data)?;
                write_file(&data.join("settings.ini"), &folder)
            }
            None => system::write(&folder),
        }
    }
}

fn read_file(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let value = text.lines().find_map(|line| line.strip_prefix(FOLDER)?.strip_prefix('='))?;
    // Earlier versions escaped backslashes and quoted some values.
    let value = value.trim().trim_matches('"').replace("\\\\", "\\");
    (!value.is_empty()).then_some(value)
}

fn write_file(path: &Path, folder: &str) -> io::Result<()> {
    fs::write(path, format!("[General]\n{FOLDER}=\"{}\"\n", folder.replace('\\', "\\\\")))
}

#[cfg(windows)]
mod system {
    use std::io;

    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;

    const KEY: &str = r"Software\VideoDownloader\VideoDownloader";

    pub fn read() -> Option<String> {
        let value: String = RegKey::predef(HKEY_CURRENT_USER).open_subkey(KEY).ok()?.get_value(super::FOLDER).ok()?;
        (!value.is_empty()).then_some(value)
    }

    pub fn write(folder: &str) -> io::Result<()> {
        RegKey::predef(HKEY_CURRENT_USER).create_subkey(KEY)?.0.set_value(super::FOLDER, &folder)
    }
}

#[cfg(not(windows))]
mod system {
    use std::io;
    use std::path::PathBuf;

    fn path() -> Option<PathBuf> {
        Some(dirs::config_dir()?.join("VideoDownloader/VideoDownloader.conf"))
    }

    pub fn read() -> Option<String> {
        super::read_file(&path()?)
    }

    pub fn write(folder: &str) -> io::Result<()> {
        let path = path().ok_or(io::ErrorKind::NotFound)?;
        std::fs::create_dir_all(path.parent().unwrap_or(&path))?;
        super::write_file(&path, folder)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_survive_a_round_trip() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("settings.ini");
        write_file(&path, r"D:\Vídeos\new").unwrap();
        assert_eq!(read_file(&path).as_deref(), Some(r"D:\Vídeos\new"));
        fs::write(&path, "[General]\ndownload_directory=E:/Videos\n").unwrap();
        assert_eq!(read_file(&path).as_deref(), Some("E:/Videos"));
    }
}
