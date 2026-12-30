<p align="center"><img src="src/video_downloader/assets/desktop-icon.svg" width="120" height="120" alt="VideoDownloader logo"></p>

<h1 align="center">VideoDownloader</h1>

<p align="center">
  <img src="https://img.shields.io/github/v/release/jotadev27/Video-Downloader?label=version&color=2f79db&style=flat-square" alt="Latest version">
  <img src="https://img.shields.io/badge/source-Rust-b7410e?style=flat-square" alt="Source: Rust">
  <img src="https://img.shields.io/badge/license-MIT-80b918?style=flat-square" alt="License: MIT">
</p>

Paste a video link, choose a resolution and save the file. Works on Windows and Linux (64-bit).

**Now written in Rust:** the application moved from Python to Rust. It looks the same, opens faster, uses less memory and downloads over 16 connections at once.

## Download

Get the files from [GitHub Releases](https://github.com/jotadev27/Video-Downloader/releases).

| Your system | File |
| --- | --- |
| Windows, installer | the one ending in `windows-x64-setup.exe` |
| Windows, no installation | the one ending in `windows-x64-portable.zip` |
| Linux | the one ending in `linux-x64-installer.tar.gz` |

## Install on Linux

Download the Linux file, open a terminal and paste:

```sh
cd ~/Downloads
tar -xzf VideoDownloader-*-linux-x64-installer.tar.gz
cd VideoDownloader-*-linux-x64
./install.sh
```

Type `y` when it asks to install the system libraries. Then open **VideoDownloader** from your applications menu.

It needs a graphical desktop and glibc 2.34 or later: Ubuntu 22.04+, Debian 12+, Linux Mint 21+, Fedora, Arch, Manjaro, openSUSE and similar. Alpine (musl) is not supported. The installer knows `apt`, `dnf`, `pacman` and `zypper`.

If something does not start, this command tells you what is missing:

```sh
~/.local/share/VideoDownloader/application/VideoDownloader --diagnose
```

To remove it:

```sh
rm -rf ~/.local/share/VideoDownloader ~/.local/share/applications/videodownloader.desktop
```

## Install on Windows

- **Installer:** run the setup file and click **Next** until **Install**.
- **Portable:** extract the whole ZIP and open `VideoDownloader\VideoDownloader.exe`.

The files are not code signed, so Windows may show a warning: choose **More info**, then **Run anyway**.

## Use

1. Paste a public video link.
2. Click **Inspect link** and pick a resolution.
3. Click download.

Videos that need a login or use DRM cannot be downloaded.

## Privacy

No telemetry, no accounts and no download history. The application connects to the links you paste and, from time to time, downloads an updated list of malicious sites from GitHub. These checks lower the risk but cannot guarantee that every site or file is safe. See [SECURITY.md](SECURITY.md).

## Check a download

Put `SHA256SUMS.txt` next to the file and run:

```sh
sha256sum -c SHA256SUMS.txt --ignore-missing
```

On Windows, compare the result of this command with the same file:

```powershell
Get-FileHash .\VideoDownloader-*-windows-x64-setup.exe
```

## Build from source

You need [Rust](https://rustup.rs) 1.95 or later.

```sh
git clone https://github.com/jotadev27/Video-Downloader.git
cd Video-Downloader/rust
cargo run --release
```

More details are in [rust/README.md](rust/README.md). The earlier Python version is still in `src/`, and the release scripts are in [packaging/v2](packaging/v2/README.md).

## License

MIT, by [jotadev27](https://github.com/jotadev27). Bundled programs keep their own licenses: see [THIRD_PARTY.md](THIRD_PARTY.md).

<a href="https://slint.dev"><img src="https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-light.svg" width="140" alt="Made with Slint"></a>
