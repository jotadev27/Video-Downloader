"""Load a small public image in a worker without retaining it on disk."""
from __future__ import annotations

import subprocess
from collections.abc import Iterable
from pathlib import Path

from PySide6.QtCore import QBuffer, QByteArray, QIODevice, QSize, Qt
from PySide6.QtGui import QImage, QImageReader

from video_downloader.domain.models import validate_public_url
from video_downloader.infrastructure.guarded_http import protect_session
from video_downloader.infrastructure.network_guard import PublicNetworkGuard
from video_downloader.infrastructure.runtime import find_tool, hidden_process_options

MAX_IMAGE_BYTES = 4 * 1024 * 1024
# Content decides the format. Vector and animated containers are not decoded.
IMAGE_FORMATS = {b"jpeg", b"jpg", b"png", b"webp"}


def decode_image(data: bytes) -> QImage | None:
    """Decode a bounded still image, or return None."""
    buffer = QBuffer()
    buffer.setData(QByteArray(data))
    buffer.open(QIODevice.ReadOnly)
    reader = QImageReader(buffer)
    if bytes(reader.format()) not in IMAGE_FORMATS:
        return None
    reader.setAutoTransform(True)
    size = reader.size()
    if size.isValid() and size.width() * size.height() > 16_000_000:
        return None
    if size.isValid() and (size.width() > 1024 or size.height() > 1024):
        reader.setScaledSize(size.scaled(QSize(1024, 1024), Qt.KeepAspectRatio))
    image = reader.read()
    return image if not image.isNull() else None


def _download(url: str, proxy_url: str | None, referrer: str) -> bytes | None:
    from curl_cffi import requests

    guard = PublicNetworkGuard()
    # Do not offer AVIF: Qt cannot decode it, and servers would prefer it.
    headers = {"Accept": "image/webp,image/png,image/jpeg;q=0.9"}
    try:
        headers["Referer"] = validate_public_url(referrer)
    except ValueError:
        pass
    # Image hosts often refuse clients that the video request already satisfied,
    # so use the same transport, with every redirect checked before connecting.
    with requests.Session(trust_env=False) as session:
        protect_session(session, guard.ensure_public)
        response = session.request("GET", validate_public_url(url), headers=headers, proxy=proxy_url,
                                   impersonate="firefox", timeout=8, stream=True)
        try:
            if response.status_code != 200:
                return None
            data = bytearray()
            for part in response.iter_content():
                data.extend(part)
                if len(data) > MAX_IMAGE_BYTES:
                    return None
            return bytes(data)
        finally:
            response.close()


def load_thumbnail(urls: Iterable[str], proxy_url: str | None, referrer: str) -> QImage | None:
    """Return the first usable cover, or None when the source provides none."""
    for url in urls:
        try:
            data = _download(url, proxy_url, referrer)
            image = decode_image(data) if data else None
        except Exception:
            # Covers unavailable/bad images without exposing private image URLs.
            continue
        if image is not None:
            return image
    return None


def frame_from_file(path: Path) -> QImage | None:
    """Use a frame of a finished local video when its page offered no cover."""
    ffmpeg = find_tool("ffmpeg")
    if not ffmpeg:
        return None
    # Openings are often black, so try later frames before the first one.
    for position in ("60", "10", "0"):
        try:
            result = subprocess.run(
                [ffmpeg, "-v", "error", "-protocol_whitelist", "file,pipe", "-ss", position,
                 "-i", str(path.resolve()), "-frames:v", "1", "-vf", "scale=960:-2",
                 "-f", "image2pipe", "-c:v", "mjpeg", "pipe:1"],
                stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                timeout=15, check=False, **hidden_process_options())
        except (OSError, subprocess.TimeoutExpired):
            return None
        if result.stdout:
            return decode_image(result.stdout)
    return None
