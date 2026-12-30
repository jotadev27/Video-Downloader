# VideoDownloader 2.0.0

The application has been rewritten in Rust. The window keeps the same design.

## Changes

- Faster startup and much lower memory use.
- Downloads over 16 connections, with retries for broken connections.
- Longer videos are recognized correctly on pages that also carry short previews.
- The cover of the video is shown.
- Settings and confirmations appear inside the window.

## Files

- `VideoDownloader-2.0.0-windows-x64-setup.exe`: Windows installer. It updates 1.0.0.
- `VideoDownloader-2.0.0-windows-x64-portable.zip`: Windows, no installation.
- `VideoDownloader-2.0.0-linux-x64-installer.tar.gz`: Linux with glibc 2.34 or later.
- `SHA256SUMS.txt`: checksums of the three files.

## Install on Linux

```sh
tar -xzf VideoDownloader-2.0.0-linux-x64-installer.tar.gz
cd VideoDownloader-2.0.0-linux-x64
./install.sh
```

## Limits

The Linux build has not yet been run on a real Linux system. The programs are not code signed. Videos that need a login or use DRM cannot be downloaded.
