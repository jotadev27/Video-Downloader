import os

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

import shutil
import subprocess
from unittest.mock import patch

import pytest
from PySide6.QtCore import QBuffer, QIODevice
from PySide6.QtGui import QImage

from video_downloader.infrastructure import thumbnail


def png(width=1920, height=1080):
    image = QImage(width, height, QImage.Format_RGB32)
    image.fill("blue")
    buffer = QBuffer()
    buffer.open(QIODevice.WriteOnly)
    image.save(buffer, "PNG")
    return bytes(buffer.data())


def test_large_cover_is_decoded_within_bounds():
    image = thumbnail.decode_image(png())
    assert (image.width(), image.height()) == (1024, 576)


@pytest.mark.parametrize("data", [
    b"", b"<html>Blocked</html>", b'<svg xmlns="http://www.w3.org/2000/svg" width="9" height="9"/>',
])
def test_content_that_is_not_a_still_image_is_refused(data):
    assert thumbnail.decode_image(data) is None


def test_local_address_is_never_contacted():
    with patch("curl_cffi.requests.Session.request") as request:
        assert thumbnail.load_thumbnail(["http://127.0.0.1/cover.png"], None, "https://example.com/") is None
    request.assert_not_called()


def test_refused_cover_falls_back_to_the_next_one():
    calls = []

    def download(url, proxy, referrer):
        calls.append(url)
        if url == "first":
            raise OSError("Refused")
        return b"<html>" if url == "second" else png(640, 360)

    with patch.object(thumbnail, "_download", download):
        image = thumbnail.load_thumbnail(["first", "second", "third"], None, "")
    assert image.width() == 640
    assert calls == ["first", "second", "third"]


@pytest.mark.skipif(not shutil.which("ffmpeg"), reason="FFmpeg is not installed")
def test_finished_short_video_provides_its_own_cover(tmp_path):
    path = tmp_path / "film.mp4"
    subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "testsrc=s=320x180:r=5", "-t", "3",
                    "-c:v", "mpeg4", str(path)], check=True)
    image = thumbnail.frame_from_file(path)
    assert (image.width(), image.height()) == (960, 540)
