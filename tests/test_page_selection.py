"""A page's preview clips must never be saved as the requested video."""
from http.cookiejar import CookieJar
from types import SimpleNamespace

from video_downloader.domain.errors import AppError, ErrorCode
from video_downloader.infrastructure import yt_dlp_gateway as module
from video_downloader.infrastructure.firefox_media_resolver import (
    FirefoxMediaResolver,
    ResolvedMedia,
)
from video_downloader.infrastructure.media_probe import MediaProbe

PAGE = "https://example.com/watch"
CLIP = "https://cdn.example.com/preview.mp4"
FILM = "https://cdn.example.com/master.m3u8"
PROBES = {CLIP: MediaProbe(CLIP, 5), FILM: MediaProbe(FILM, 4200, 1080, None, True)}


class Guard:
    def ensure_public(self, url):
        pass


class Client:
    def __init__(self, options):
        self.params = dict(options)
        self.cookiejar = CookieJar()

    def __enter__(self):
        return self

    def __exit__(self, *args):
        pass

    def urlopen(self, request):
        raise AssertionError("Probing is replaced in this test")

    def extract_info(self, url, download=False):
        if url == PAGE:
            clip = {"extractor_key": "HTML5MediaEmbed", "formats": [{"url": CLIP, "vcodec": None}]}
            return {"_type": "playlist", "extractor_key": "Generic", "title": "Film", "entries": [clip, clip]}
        return {"formats": [{"url": url, "height": height, "vcodec": None} for height in (1080, 720)]
                if url == FILM else [{"url": url, "vcodec": None}]}


def gateway(monkeypatch, resolver):
    monkeypatch.setattr(module, "select_main_media", lambda urls, fetch: max(
        (PROBES[url] for url in urls), key=lambda item: item.duration, default=None))
    instance = module.YtDlpGateway(resolver, Guard())
    instance._module = lambda: SimpleNamespace(YoutubeDL=Client)
    return instance


def test_script_player_replaces_html_previews_and_lists_every_quality(monkeypatch):
    class Resolver:
        def resolve(self, url, proxy=None):
            return ResolvedMedia(PAGE, CLIP, "Film", 5, 320, 180, None,
                                 candidates=((CLIP, ()), (FILM, (("referer", PAGE),))))

    instance = gateway(monkeypatch, Resolver())
    info = instance.inspect(PAGE)
    assert info.duration_seconds == 4200
    assert [item.height for item in info.qualities] == [1080, 720]
    assert not info.likely_preview
    chosen = instance._resolved_media[PAGE]
    assert chosen.media_url == FILM
    assert chosen.headers["Referer"] == PAGE


def test_clip_is_labelled_as_preview_when_nothing_longer_exists(monkeypatch):
    class Resolver:
        def resolve(self, url, proxy=None):
            raise AppError(ErrorCode.VERIFICATION_REQUIRED, "Unavailable")

    info = gateway(monkeypatch, Resolver()).inspect(PAGE)
    assert info.duration_seconds == 5
    assert info.likely_preview


def test_unused_prepared_browser_is_always_released(monkeypatch):
    released = []

    class Resolver:
        def release(self):
            released.append(True)

        def resolve(self, url, proxy=None):
            raise AppError(ErrorCode.VERIFICATION_REQUIRED, "Unavailable")

    gateway(monkeypatch, Resolver()).inspect(PAGE)
    assert released == [True]


def test_stream_playlist_precedes_clip_when_nothing_can_be_measured(monkeypatch):
    resolver = FirefoxMediaResolver(network_guard=Guard())
    monkeypatch.setattr(resolver, "_open_page", lambda url: {
        "page": PAGE, "title": "Film", "currentSrc": "blob:https://example.com/1", "duration": 4200,
        "media": [CLIP, FILM], "manifests": [FILM], "videoHeight": 720})
    resolved = resolver.resolve(PAGE)
    assert resolved.media_url == FILM
    assert resolved.duration_seconds == 4200
    assert resolved.using(CLIP).duration_seconds is None


def test_page_gets_more_time_while_the_main_player_has_no_playlist():
    settle = FirefoxMediaResolver._settle_seconds
    assert settle({"currentSrc": "blob:x"}, False, 5) == 10
    assert settle({"currentSrc": ""}, True, 5) == 10
    assert settle({"manifests": [FILM], "duration": 4200}, False, 5) < 1
    assert settle({"currentSrc": CLIP, "videoHeight": 720}, False, 1) < 1
