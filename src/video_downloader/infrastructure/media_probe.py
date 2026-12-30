"""Tell the full video apart from previews, trailers and advertisements.

A page often requests short clips before its main player starts, so the order of
requests says nothing about which file the user wants. Measure each candidate
from its playlist or header and rank by duration instead.
"""
from __future__ import annotations

import re
from collections.abc import Callable, Iterable
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from urllib.parse import urljoin, urlsplit

MAX_CANDIDATES = 24
MAX_PLAYLIST_BYTES = 8 * 1024 * 1024
HEADER_BYTES = 256 * 1024
# Used only to order files whose duration cannot be read (about 2 Mbit/s).
ASSUMED_BYTES_PER_SECOND = 250_000
PREVIEW_SECONDS = 90

# fetch(url, byte_limit, ranged) -> (body, final_url, complete_size)
Fetch = Callable[[str, int, bool], tuple[bytes, str, int | None]]


@dataclass(frozen=True, slots=True)
class MediaProbe:
    url: str
    duration: float | None = None
    height: int | None = None
    size: int | None = None
    is_master: bool = False
    variants: tuple[str, ...] = ()

    @property
    def weight(self) -> float:
        if self.duration:
            return self.duration
        return (self.size or 0) / ASSUMED_BYTES_PER_SECOND


def is_manifest(url: str) -> bool:
    return urlsplit(url).path.lower().endswith((".m3u8", ".mpd"))


def playlist_duration(text: str) -> float | None:
    values = re.findall(r"^#EXTINF:\s*([0-9.]+)", text, re.MULTILINE)
    try:
        return sum(map(float, values)) or None
    except ValueError:
        return None


def _master_variants(text: str, base: str) -> list[tuple[int, int, str]]:
    variants = []
    lines = [line.strip() for line in text.splitlines()]
    for index, line in enumerate(lines):
        if not line.startswith("#EXT-X-STREAM-INF:"):
            continue
        uri = next((item for item in lines[index + 1:] if item and not item.startswith("#")), None)
        if uri:
            height = re.search(r"RESOLUTION=\d+x(\d+)", line)
            bandwidth = re.search(r"(?<!-)BANDWIDTH=(\d+)", line)
            variants.append((int(height[1]) if height else 0,
                             int(bandwidth[1]) if bandwidth else 0, urljoin(base, uri)))
    return variants


def dash_duration(text: str) -> float | None:
    match = re.search(
        r'mediaPresentationDuration="P(?:(\d+)D)?T?(?:(\d+)H)?(?:(\d+)M)?(?:([\d.]+)S)?"', text)
    if not match:
        return None
    days, hours, minutes, seconds = (float(value or 0) for value in match.groups())
    return days * 86400 + hours * 3600 + minutes * 60 + seconds or None


def mp4_duration(data: bytes) -> float | None:
    position = data.find(b"mvhd")
    if position < 0:
        return None
    version = data[position + 4:position + 5]
    start, width = (position + 24, 8) if version == b"\x01" else (position + 16, 4)
    scale = int.from_bytes(data[start:start + 4], "big")
    ticks = data[start + 4:start + 4 + width]
    if not scale or len(ticks) < width or ticks == b"\xff" * width:
        return None
    return int.from_bytes(ticks, "big") / scale or None


def probe_media(url: str, fetch: Fetch) -> MediaProbe | None:
    """Measure one candidate, or return None when the source refuses it."""
    try:
        manifest = is_manifest(url)
        body, final_url, size = fetch(url, MAX_PLAYLIST_BYTES if manifest else HEADER_BYTES, not manifest)
        if not manifest and len(body) >= HEADER_BYTES and body.lstrip().startswith(b"#EXTM3U"):
            body, final_url, size = fetch(url, MAX_PLAYLIST_BYTES, False)
        if body.lstrip().startswith(b"#EXTM3U"):
            text = body.decode("utf-8", "replace")
            variants = _master_variants(text, final_url)
            if not variants:
                return MediaProbe(url, playlist_duration(text))
            height, _, best = max(variants)
            duration = None
            try:
                playlist, _, _ = fetch(best, MAX_PLAYLIST_BYTES, False)
                duration = playlist_duration(playlist.decode("utf-8", "replace"))
            except Exception:
                pass  # The master is still the best description of this stream.
            return MediaProbe(url, duration, height or None, None, True,
                              tuple(item[2] for item in variants))
        if b"<MPD" in body[:4096]:
            text = body.decode("utf-8", "replace")
            heights = [int(value) for value in re.findall(r'\bheight="(\d+)"', text)]
            return MediaProbe(url, dash_duration(text), max(heights, default=None), None, True)
        if manifest:
            return None
        return MediaProbe(url, mp4_duration(body), None, size)
    except Exception:
        return None  # Never expose private media URLs through probe errors.


def select_main_media(urls: Iterable[str], fetch: Fetch) -> MediaProbe | None:
    """Return the longest candidate, preferring the one offering every quality."""
    ordered = sorted(dict.fromkeys(urls), key=lambda url: not is_manifest(url))[:MAX_CANDIDATES]
    if not ordered:
        return None
    with ThreadPoolExecutor(min(8, len(ordered)), thread_name_prefix="media-probe") as pool:
        probes = [item for item in pool.map(lambda url: probe_media(url, fetch), ordered) if item]
    longest = max((item.weight for item in probes), default=0)
    if longest <= 0:
        return None
    # Renditions of one film differ by fractions of a second.
    return max((item for item in probes if item.weight >= longest * 0.97),
               key=lambda item: (item.is_master, item.duration is not None, item.height or 0,
                                 item.size or 0))
