# VideoDownloader in Rust

The same application as the Python version, rewritten in safe Rust with a [Slint](https://slint.dev) window. Both versions live side by side until the Rust one replaces the other.

## Run it

You need [Rust](https://rustup.rs) 1.95 or later and, on Windows, the Visual Studio C++ build tools.

```powershell
cargo run --release
```

The application looks for `firefox`, `ffmpeg`, `ffprobe`, `node`, and `yt-dlp` in `build/runtime`, then in `PATH`.

## Check it

```powershell
cargo test
cargo clippy --all-targets
cargo run --release -- --diagnose | Out-Host
```

`cargo test` serves its own video from this computer and contacts no website. It also saves pictures of every screen in `target/screens`.

## How it is organized

| Folder | Purpose |
| --- | --- |
| `src/domain` | Rules without network or files: links, names, progress, errors |
| `src/guard` | Blocks private addresses and known malicious sites for every connection |
| `src/media` | Reads playlists, measures videos, validates files, loads covers |
| `src/download` | Fetches files and streams over 16 connections and joins them |
| `src/browser` | Opens unknown pages in a disposable, isolated Firefox |
| `src/engine` | Recognizes a link, finds its main video, chooses the streams |
| `src/app` | What the user can do: inspect, download, settings |
| `src/window`, `ui` | The window and its design |
| `tests` | Whole downloads from a misbehaving server, and answers recorded from the Python version |

yt-dlp runs as a separate program behind a local filter. Its links and cookies travel through standard input, never as visible arguments.

## Migration report

[docs/migration-report.html](docs/migration-report.html) records what was measured during the move from Python. Download it and open it in a browser.
