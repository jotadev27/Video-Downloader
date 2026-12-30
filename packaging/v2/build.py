"""Assemble the VideoDownloader 2.0.0 release files in installer/.

Run one step at a time: windows, linux, then checksums. See README.md here.
"""
from __future__ import annotations

import argparse
import hashlib
import io
import json
import shutil
import stat
import subprocess
import tarfile
import zipfile
from pathlib import Path

VERSION = "2.0.0"
ROOT = Path(__file__).resolve().parents[2]
BUILD = ROOT / "build"
DOWNLOADS = BUILD / "downloads"
UNPACKED = BUILD / "stage-in"
OUTPUT = ROOT / "installer"
WINDOWS_STAGE = BUILD / "release/windows-x64"
WINDOWS_PROGRAM = BUILD / "target-win/release/VideoDownloader.exe"
LINUX_PROGRAM = BUILD / "target-linux/x86_64-unknown-linux-gnu/release/VideoDownloader"
LINUX_NAME = f"VideoDownloader-{VERSION}-linux-x64"
SETUP = f"VideoDownloader-{VERSION}-windows-x64-setup.exe"
PORTABLE = f"VideoDownloader-{VERSION}-windows-x64-portable.zip"
LINUX_PACKAGE = f"{LINUX_NAME}-installer.tar.gz"
DOCUMENTS = ("LICENSE", "THIRD_PARTY.md", "SECURITY.md")

WINDOWS_NOTES = f"""VideoDownloader {VERSION} - Windows x64

Extract the whole ZIP, then open VideoDownloader\\VideoDownloader.exe.
Keep the tools folder beside the application folder. Nothing is installed.
Settings and temporary files stay in the data folder of this package.
See SECURITY.md for protection limits and THIRD_PARTY.md for licenses.
"""

LINUX_NOTES = f"""VideoDownloader {VERSION} - Linux x64

Open a terminal in this folder and run:

    ./install.sh

Then open VideoDownloader from the applications menu.
"""


def only_child(folder: Path) -> Path:
    children = [child for child in folder.iterdir() if child.is_dir()]
    if len(children) != 1:
        raise SystemExit(f"Expected one folder inside {folder.name}")
    return children[0]


def crate_notices(target: str) -> str:
    """Collect the license files of every Rust crate built into the program."""
    metadata = json.loads(subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--locked", "--offline", "--filter-platform", target],
        cwd=ROOT / "rust", check=True, capture_output=True).stdout)
    used = {node["id"] for node in metadata["resolve"]["nodes"]}
    parts = []
    for package in sorted(metadata["packages"], key=lambda item: (item["name"], item["version"])):
        if package["id"] not in used or package["name"] == "video-downloader":
            continue
        parts.append(f"{'=' * 72}\n{package['name']} {package['version']} - {package['license']}\n")
        folder = Path(package["manifest_path"]).parent
        for notice in sorted(folder.iterdir()):
            if notice.is_file() and notice.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE")):
                parts.append(notice.read_text(encoding="utf-8", errors="replace"))
    return "\n".join(parts)


def common_notices(target: str) -> dict[str, bytes]:
    ffmpeg = only_child(UNPACKED / "ffmpeg")
    node = only_child(UNPACKED / "node")
    notices = {
        "rust-crates.txt": crate_notices(target).encode(),
        "HAGEZI-LICENSE.txt": (ROOT / "src/video_downloader/assets/HAGEZI-LICENSE.txt").read_bytes(),
        "Node-LICENSE.txt": (node / "LICENSE").read_bytes(),
    }
    if "windows" in target:
        notices["FFmpeg-GPL-3.0.txt"] = (ffmpeg / "LICENSE").read_bytes()
        notices["FFmpeg-BUILD.txt"] = (ffmpeg / "README.txt").read_bytes()
    return notices


def windows() -> None:
    """Create the portable ZIP and the setup wizard from one staged folder."""
    if WINDOWS_STAGE.exists():
        shutil.rmtree(WINDOWS_STAGE)
    (WINDOWS_STAGE / "VideoDownloader").mkdir(parents=True)
    shutil.copy2(WINDOWS_PROGRAM, WINDOWS_STAGE / "VideoDownloader")
    tools = WINDOWS_STAGE / "tools"
    (tools / "bin").mkdir(parents=True)
    for name in ("ffmpeg.exe", "ffprobe.exe"):
        shutil.copy2(only_child(UNPACKED / "ffmpeg") / "bin" / name, tools / "bin" / name)
    # The official signed Node.js program; it has the same version as the Linux one.
    shutil.copy2(DOWNLOADS / "node.exe", tools / "bin/node.exe")
    shutil.copytree(BUILD / "runtime/ytdlp", tools / "ytdlp", ignore=shutil.ignore_patterns("__pycache__"))
    # Unpacked straight from Mozilla's signed installer, so it holds no profile.
    shutil.copytree(UNPACKED / "firefox-win/core", tools / "firefox")
    (WINDOWS_STAGE / "licenses").mkdir()
    for name, content in common_notices("x86_64-pc-windows-msvc").items():
        (WINDOWS_STAGE / "licenses" / name).write_bytes(content)
    for name in DOCUMENTS:
        shutil.copy2(ROOT / name, WINDOWS_STAGE / name)
    (WINDOWS_STAGE / "README.txt").write_text(WINDOWS_NOTES, encoding="utf-8", newline="\r\n")

    OUTPUT.mkdir(exist_ok=True)
    with zipfile.ZipFile(OUTPUT / PORTABLE, "w", zipfile.ZIP_DEFLATED, compresslevel=6) as package:
        for path in sorted(WINDOWS_STAGE.rglob("*")):
            if path.is_file():
                package.write(path, path.relative_to(WINDOWS_STAGE).as_posix())
    wizard_art()
    subprocess.run([str(BUILD / "InnoSetup/ISCC.exe"), "/Q", str(ROOT / "packaging/v2/windows-installer.iss")],
                   check=True)


def wizard_art() -> None:
    """Draw the two pictures of the setup wizard from the application mark."""
    script = (
        "import sys\n"
        "from PySide6.QtGui import QColor, QImage, QPainter\n"
        "from PySide6.QtCore import Qt\n"
        "mark = QImage(sys.argv[1])\n"
        "for size, mark_size, place, color, out in (((164, 314), 138, (13, 78), '#172438', sys.argv[2]),\n"
        "                                          ((55, 55), 51, (2, 2), '#ffffff', sys.argv[3])):\n"
        "    canvas = QImage(*size, QImage.Format_RGB32)\n"
        "    canvas.fill(QColor(color))\n"
        "    painter = QPainter(canvas)\n"
        "    painter.drawImage(*place, mark.scaled(mark_size, mark_size, Qt.KeepAspectRatio, Qt.SmoothTransformation))\n"
        "    painter.end()\n"
        "    assert canvas.save(out, 'BMP')\n")
    art = BUILD / "windows"
    art.mkdir(parents=True, exist_ok=True)
    subprocess.run([str(ROOT / ".venv/Scripts/python.exe"), "-c", script,
                    str(ROOT / "src/video_downloader/assets/VideoDownloader.png"),
                    str(art / "wizard-banner.bmp"), str(art / "wizard-logo.bmp")], check=True)


def linux() -> None:
    """Create the Linux archive, keeping the permissions of the official archives."""
    OUTPUT.mkdir(exist_ok=True)
    with tarfile.open(OUTPUT / LINUX_PACKAGE, "w:gz", compresslevel=6) as package:
        def entry(name: str, mode: int, content: bytes = b"", link: str = "", kind: bytes = tarfile.REGTYPE) -> None:
            member = tarfile.TarInfo(f"{LINUX_NAME}/{name}" if name else LINUX_NAME)
            member.mode, member.type, member.linkname = mode, kind, link
            member.size = len(content) if kind == tarfile.REGTYPE else 0
            package.addfile(member, io.BytesIO(content) if member.size else None)

        def text(path: Path) -> bytes:
            # A shell refuses Windows line endings.
            return path.read_bytes().replace(b"\r\n", b"\n")

        for folder in ("", "tools", "tools/bin", "tools/ytdlp", "licenses"):
            entry(folder, 0o755, kind=tarfile.DIRTYPE)
        entry("VideoDownloader", 0o755, LINUX_PROGRAM.read_bytes())
        entry("install.sh", 0o755, text(ROOT / "packaging/v2/install.sh"))
        entry("README.txt", 0o644, LINUX_NOTES.encode())
        entry("videodownloader.png", 0o644, (ROOT / "src/video_downloader/assets/VideoDownloader.png").read_bytes())
        for name in DOCUMENTS:
            entry(name, 0o644, text(ROOT / name))
        for name, content in common_notices("x86_64-unknown-linux-gnu").items():
            entry(f"licenses/{name}", 0o644, content)
        entry("tools/bin/node", 0o755, (only_child(UNPACKED / "node") / "bin/node").read_bytes())

        with tarfile.open(DOWNLOADS / "firefox-linux.tar.xz") as browser:
            for member in browser:
                relative = member.name.removeprefix("firefox").strip("/")
                if not member.name.startswith("firefox") or ".." in Path(relative).parts:
                    raise SystemExit("Unexpected path in the browser archive")
                member.name = f"{LINUX_NAME}/tools/firefox" + (f"/{relative}" if relative else "")
                member.uid = member.gid = 0
                member.uname = member.gname = ""
                package.addfile(member, browser.extractfile(member) if member.isfile() else None)

        with zipfile.ZipFile(DOWNLOADS / "yt-dlp_linux.zip") as archive:
            for item in archive.infolist():
                name = item.filename.rstrip("/")
                if name.startswith("/") or ".." in Path(name).parts:
                    raise SystemExit("Unexpected path in the yt-dlp archive")
                name = "yt-dlp" if name == "yt-dlp_linux" else name
                mode = item.external_attr >> 16
                if item.is_dir():
                    entry(f"tools/ytdlp/{name}", 0o755, kind=tarfile.DIRTYPE)
                elif stat.S_ISLNK(mode):
                    entry(f"tools/ytdlp/{name}", 0o777, link=archive.read(item).decode(), kind=tarfile.SYMTYPE)
                else:
                    program = name == "yt-dlp" or mode & 0o111 or ".so" in name
                    entry(f"tools/ytdlp/{name}", 0o755 if program else 0o644, archive.read(item))


def checksums() -> None:
    """Write the manifest and refuse anything that does not belong in the release."""
    expected = {SETUP, PORTABLE, LINUX_PACKAGE, "SHA256SUMS.txt"}
    found = {path.name for path in OUTPUT.iterdir()}
    if found - expected or expected - found - {"SHA256SUMS.txt"}:
        raise SystemExit(f"Unexpected installer contents: {sorted(found)}")
    lines = []
    for name in (LINUX_PACKAGE, PORTABLE, SETUP):
        with (OUTPUT / name).open("rb") as stream:
            lines.append(f"{hashlib.file_digest(stream, 'sha256').hexdigest()}  {name}")
    (OUTPUT / "SHA256SUMS.txt").write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
    print("\n".join(lines))


if __name__ == "__main__":
    steps = {"windows": windows, "linux": linux, "checksums": checksums}
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("step", choices=steps)
    steps[parser.parse_args().step]()
