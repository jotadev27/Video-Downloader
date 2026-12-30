"""Download one large file over several connections with HTTP byte ranges."""
from __future__ import annotations

import os
from collections.abc import Callable, Mapping
from typing import Any

MINIMUM_SPLIT_BYTES = 16 * 1024 * 1024
MINIMUM_PART_BYTES = 4 * 1024 * 1024
MAXIMUM_PART_BYTES = 16 * 1024 * 1024
SIZE_KEY = "_videodownloader_exact_size"


def split_ranges(total: int, connections: int) -> list[tuple[int, int]]:
    """Return half-open byte ranges that cover the file exactly once."""
    part = min(MAXIMUM_PART_BYTES, max(MINIMUM_PART_BYTES, total // (connections * 4)))
    return [(start, min(start + part, total)) for start in range(0, total, part)]


def _supported_size(client, info: Mapping[str, Any]) -> int | None:
    """Ask for one byte; only an exact partial response proves range support."""
    from yt_dlp.networking import Request

    headers = {**(info.get("http_headers") or {}), "Range": "bytes=0-0", "Accept-Encoding": "identity"}
    try:
        response = client.urlopen(Request(info["url"], headers=headers))
    except Exception:
        return None  # The normal downloader reports or recovers from the failure.
    try:
        unit, _, value = (response.get_header("Content-Range") or "").partition(" ")
        bounds, _, total = value.partition("/")
        if response.status == 206 and unit == "bytes" and bounds == "0-0" and total.isdigit():
            return int(total)
        return None
    finally:
        response.close()


def enable_parallel_ranges(client, connections: int) -> None:
    """Split eligible files; leave every other format to its own downloader."""
    from yt_dlp.downloader.fragment import FragmentFD

    class RangeFD(FragmentFD):
        FD_NAME = "ranges"

        def real_download(self, filename, info_dict):
            ranges = split_ranges(info_dict[SIZE_KEY], connections)
            context = {"filename": filename, "total_frags": len(ranges)}
            self._prepare_and_start_frag_download(context, info_dict)
            return self.download_and_append_fragments(context, ({
                "frag_index": index, "index": index - 1, "url": info_dict["url"],
                "byte_range": {"start": start, "end": end},
            } for index, (start, end) in enumerate(ranges, 1)
                if index > context["fragment_index"]), info_dict)

    original: Callable = client.dl

    def download(name, info, subtitle=False, test=False):
        if (subtitle or test or name == "-" or info.get("protocol") not in {"http", "https"}
                or info.get("downloader_options") or info.get("request_data")):
            return original(name, info, subtitle, test)
        size = _supported_size(client, info)
        if not size or size < MINIMUM_SPLIT_BYTES:
            return original(name, info, subtitle, test)
        details = client._copy_infodict(info) | {SIZE_KEY: size}
        if details.get("http_headers") is None:
            details["http_headers"] = client._calc_headers(details)
        downloader = RangeFD(client, client.params)
        for hook in client._progress_hooks:
            downloader.add_progress_hook(hook)
        result = downloader.download(name, details)
        if os.path.isfile(name) and os.path.getsize(name) != size:
            # The server changed or ignored a range. Never keep a damaged file.
            os.remove(name)
            return original(name, info, subtitle, test)
        return result

    client.dl = download
