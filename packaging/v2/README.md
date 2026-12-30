# Release builds for 2.0.0

The results go to `installer/`, which Git ignores: the Windows setup and portable ZIP, the Linux archive and `SHA256SUMS.txt`. Attach them to a GitHub release by hand.

## Inputs

Put these under `build/`, which Git also ignores. Download them only from the official sites and check their published checksums.

| Path | Content |
| --- | --- |
| `stage-in/ffmpeg/` | gyan.dev FFmpeg essentials for Windows, unpacked |
| `stage-in/node/` | Node.js 26.15.1 for Linux x64, unpacked |
| `stage-in/firefox-win/` | Mozilla's Windows Firefox installer, unpacked with `tar -xf` |
| `downloads/node.exe` | Node.js 26.15.1 for Windows x64 |
| `downloads/firefox-linux.tar.xz` | Mozilla's Linux Firefox |
| `downloads/yt-dlp_linux.zip` | Official yt-dlp Linux folder build |
| `runtime/ytdlp/` | Official yt-dlp Windows folder build |
| `InnoSetup/` | Inno Setup 7.1 in portable mode |

## Programs

The programs record the folder of their dependencies. Set `CARGO_HOME` to a folder whose path has no personal name before building, and search the results for your user name. `--remap-path-prefix` alone does not cover the C code.

Windows, without a Visual C++ runtime dependency:

```sh
RUSTFLAGS="-C target-feature=+crt-static" CARGO_TARGET_DIR=../build/target-win cargo build --release --locked
```

Linux: build natively on an old distribution, or cross-compile with [cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild) for `x86_64-unknown-linux-gnu.2.34` with `CARGO_TARGET_DIR=../build/target-linux`. From Windows, also give the linker a stand-in `libfontconfig.so.1` (override the `fontconfig` build script with `--config`) and give `winresource` stand-ins through `WINDRES` and `AR`.

## Package

```sh
python packaging/v2/build.py windows
python packaging/v2/build.py linux
python packaging/v2/build.py checksums
python packaging/audit-public-source.py
```
