import struct

import pytest

from video_downloader.infrastructure.media_probe import (
    dash_duration,
    mp4_duration,
    select_main_media,
)

BASE = "https://cdn.example.com/"
MASTER = ("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=100,RESOLUTION=640x360\nlow.m3u8\n"
          "#EXT-X-STREAM-INF:AVERAGE-BANDWIDTH=9,BANDWIDTH=900,RESOLUTION=1920x1080\nhigh.m3u8\n")


def playlist(seconds):
    return "#EXTM3U\n" + "#EXTINF:10.0,\nsegment.ts\n" * (seconds // 10) + "#EXT-X-ENDLIST\n"


def mp4(seconds):
    return b"\0\0\0\x18ftypisom" + b"\0\0\0\x6cmvhd" + struct.pack(">IIIII", 0, 0, 0, 1000, seconds * 1000)


def fetcher(files):
    def fetch(url, limit, ranged):
        body = files[url.removeprefix(BASE)]
        data = body.encode() if isinstance(body, str) else body
        return data[:limit], url, len(data)
    return fetch


def test_long_stream_wins_over_previews_requested_first():
    files = {"preview-1.mp4": mp4(5), "preview-2.mp4": mp4(8), "ad.m3u8": playlist(30),
             "master.m3u8": MASTER, "low.m3u8": playlist(4200), "high.m3u8": playlist(4200)}
    selected = select_main_media([BASE + name for name in files], fetcher(files))
    assert selected.url == BASE + "master.m3u8"
    assert selected.duration == 4200
    assert selected.height == 1080


def test_single_file_wins_over_short_playlist():
    files = {"trailer.m3u8": playlist(40), "film.mp4": mp4(3600)}
    assert select_main_media([BASE + name for name in files], fetcher(files)).url == BASE + "film.mp4"


def test_refused_candidates_are_ignored_and_nothing_measured_returns_none():
    files = {"clip.mp4": mp4(5)}
    urls = [BASE + "forbidden.m3u8", BASE + "clip.mp4"]
    assert select_main_media(urls, fetcher(files)).duration == 5
    assert select_main_media([BASE + "forbidden.m3u8"], fetcher(files)) is None
    assert select_main_media([], fetcher(files)) is None


@pytest.mark.parametrize("data,expected", [
    (mp4(5), 5), (b"\0" * 64, None), (b"mvhd", None),
    (b"mvhd\x01" + b"\0" * 19 + struct.pack(">IQ", 1000, 7000), 7),
])
def test_mp4_duration_handles_both_versions_and_damaged_headers(data, expected):
    assert mp4_duration(data) == expected


def test_dash_duration():
    assert dash_duration('<MPD mediaPresentationDuration="PT1H10M2.5S">') == 4202.5
    assert dash_duration("<MPD>") is None
