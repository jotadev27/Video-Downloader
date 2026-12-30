"""Real transfers against a loopback server: complete bytes and few connections."""
import hashlib
import os
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from threading import Thread

import pytest

from video_downloader.domain.models import DownloadRequest
from video_downloader.infrastructure.parallel_ranges import MINIMUM_SPLIT_BYTES, split_ranges
from video_downloader.infrastructure.yt_dlp_gateway import CONNECTIONS, YtDlpGateway

SEGMENTS = 120


class FixtureGuard:
    def ensure_public(self, url):
        assert url.startswith("http://127.0.0.1:")


@contextmanager
def server(payload, ranges=True, busy=0):
    state = {"connections": 0, "partial": 0, "busy": busy}

    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def setup(self):
            state["connections"] += 1
            super().setup()

        def log_message(self, *args):
            pass

        def reply(self, body, kind, status=200, headers=()):
            self.send_response(status)
            self.send_header("Content-Type", kind)
            self.send_header("Content-Length", str(len(body)))
            for name, value in headers:
                self.send_header(name, value)
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self):
            if self.path == "/film.m3u8":
                lines = "".join(f"#EXTINF:10,\n/s{index}.ts\n" for index in range(SEGMENTS))
                self.reply(f"#EXTM3U\n#EXT-X-TARGETDURATION:10\n{lines}#EXT-X-ENDLIST\n".encode(),
                           "application/vnd.apple.mpegurl")
            elif self.path.endswith(".ts"):
                if state["busy"] > 0:
                    state["busy"] -= 1
                    self.reply(b"", "text/plain", 503)
                else:
                    self.reply(b"%05d" % int(self.path[2:-3]) * 100, "video/mp2t")
            elif ranges and (wanted := self.headers.get("Range")):
                start, end = wanted.removeprefix("bytes=").split("-")
                end = min(int(end or len(payload) - 1), len(payload) - 1)
                state["partial"] += 1
                self.reply(payload[int(start):end + 1], "video/mp4", 206,
                           [("Content-Range", f"bytes {start}-{end}/{len(payload)}")])
            else:
                self.reply(payload, "video/mp4")

    instance = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    instance.daemon_threads = True
    Thread(target=instance.serve_forever, daemon=True).start()
    try:
        yield f"http://127.0.0.1:{instance.server_port}", state
    finally:
        instance.shutdown()
        instance.server_close()


def download(url, directory):
    gateway = YtDlpGateway(network_guard=FixtureGuard())
    events = []
    result = gateway.download(DownloadRequest(url, directory, 0), events.append, lambda: False)
    return result.file_path, events


@pytest.mark.parametrize("total", [MINIMUM_SPLIT_BYTES, 100_000_001, 5_000_000_000])
def test_ranges_cover_every_byte_exactly_once(total):
    ranges = split_ranges(total, CONNECTIONS)
    assert ranges[0][0] == 0 and ranges[-1][1] == total
    assert all(left[1] == right[0] for left, right in zip(ranges, ranges[1:]))


@pytest.mark.parametrize("supported", [True, False])
def test_large_file_is_identical_with_and_without_range_support(tmp_path, supported):
    payload = os.urandom(MINIMUM_SPLIT_BYTES + 12345)
    with server(payload, ranges=supported) as (base, state):
        path, events = download(base + "/film.mp4", tmp_path)
    assert hashlib.sha256(path.read_bytes()).digest() == hashlib.sha256(payload).digest()
    assert (state["partial"] > 2) is supported
    assert any(event.total_bytes == len(payload) for event in events)
    fractions = [event.completed_fraction for event in events if event.completed_fraction is not None]
    assert fractions and all(0 <= value <= 1 for value in fractions)


def test_segments_share_connections_stay_ordered_and_survive_a_busy_server(tmp_path, monkeypatch):
    # Remuxing needs FFmpeg and real video; this test only concerns the transfer.
    monkeypatch.setattr("yt_dlp.postprocessor.ffmpeg.FFmpegFixupM3u8PP.run", lambda self, info: ([], info))
    with server(b"", busy=5) as (base, state):
        path, _ = download(base + "/film.m3u8", tmp_path)
    assert path.read_bytes() == b"".join(b"%05d" % index * 100 for index in range(SEGMENTS))
    assert state["connections"] <= CONNECTIONS + 2
