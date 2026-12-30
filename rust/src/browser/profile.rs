//! Prepare a private profile that shares nothing with the user's browser.

use std::ffi::OsString;
use std::path::Path;
use std::{env, fs, io};

const PREFERENCES: &str = r#"user_pref("datareporting.policy.dataSubmissionEnabled", false);
user_pref("datareporting.healthreport.uploadEnabled", false);
user_pref("toolkit.telemetry.enabled", false);
user_pref("browser.ping-centre.telemetry", false);
user_pref("browser.shell.checkDefaultBrowser", false);
user_pref("browser.tabs.warnOnClose", false);
user_pref("privacy.trackingprotection.enabled", true);
user_pref("privacy.trackingprotection.pbmode.enabled", true);
user_pref("privacy.trackingprotection.cryptomining.enabled", true);
user_pref("privacy.trackingprotection.fingerprinting.enabled", true);
user_pref("browser.contentblocking.category", "strict");
user_pref("browser.privatebrowsing.autostart", true);
user_pref("network.lna.enabled", true);
user_pref("network.lna.blocking", true);
user_pref("network.lna.block_trackers", true);
user_pref("network.lna.etp.enabled", true);
user_pref("network.lna.skip-domains", "");
user_pref("media.peerconnection.enabled", false);
user_pref("network.http.http3.enable", false);
user_pref("network.webtransport.enabled", false);
user_pref("network.prefetch-next", false);
user_pref("network.dns.disablePrefetch", true);
user_pref("network.predictor.enabled", false);
user_pref("dom.disable_open_during_load", true);
user_pref("permissions.default.desktop-notification", 2);
user_pref("permissions.default.geo", 2);
user_pref("permissions.default.camera", 2);
user_pref("permissions.default.microphone", 2);
user_pref("browser.download.folderList", 2);
user_pref("browser.download.useDownloadDir", true);
user_pref("browser.download.always_ask_before_handling_new_types", true);
"#;

/// Write the settings that keep the session private.
pub fn write_preferences(profile: &Path) -> io::Result<()> {
    let downloads = profile.join("downloads");
    fs::create_dir(&downloads)?;
    let folder = serde_json::Value::from(downloads.to_string_lossy()).to_string();
    let preferences = format!(
        "{PREFERENCES}user_pref(\"browser.download.dir\", {folder});\nuser_pref(\"browser.download.lastDir\", {folder});\n");
    fs::write(profile.join("user.js"), preferences)
}

/// Create the folders of the session and describe them to the browser.
pub fn environment(profile: &Path) -> io::Result<Vec<(OsString, OsString)>> {
    let folder = |name: &str| -> io::Result<OsString> {
        let path = profile.join(name);
        fs::create_dir(&path)?;
        Ok(path.into())
    };
    let (cache, config, data) = (folder("cache")?, folder("config")?, folder("data")?);
    let (runtime, temporary) = (folder("runtime")?, folder("tmp")?);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700))?;
    }
    let inherited = |name: &str, default: &str| env::var_os(name).unwrap_or_else(|| default.into());
    let mut variables: Vec<(OsString, OsString)> = [
        ("HOME", profile.into()),
        ("PATH", inherited("PATH", "/usr/bin:/bin")),
        ("LANG", inherited("LANG", "C.UTF-8")),
        ("LC_ALL", inherited("LC_ALL", "")),
        ("TZ", inherited("TZ", "UTC")),
        ("TMPDIR", temporary.clone()),
        ("XDG_CACHE_HOME", cache),
        ("XDG_CONFIG_HOME", config.clone()),
        ("XDG_DATA_HOME", data.clone()),
        ("XDG_RUNTIME_DIR", runtime),
        ("MOZ_CRASHREPORTER_DISABLE", "1".into()),
        ("MOZ_DISABLE_AUTO_SAFE_MODE", "1".into()),
    ].map(|(name, value)| (name.into(), value)).into();
    if cfg!(windows) {
        // Windows DLL loading and networking require these system locations.
        for name in ["SystemRoot", "WINDIR", "SYSTEMDRIVE", "COMSPEC"] {
            variables.extend(env::var_os(name).map(|value| (name.into(), value)));
        }
        variables.extend([("USERPROFILE", profile.into()), ("APPDATA", config), ("LOCALAPPDATA", data),
            ("TEMP", temporary.clone()), ("TMP", temporary)].map(|(name, value)| (name.into(), value)));
    }
    Ok(variables)
}
