from __future__ import annotations

import hashlib
import json
import os
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
from collections.abc import Callable
from concurrent.futures import Future
from contextlib import contextmanager
from dataclasses import dataclass, replace
from pathlib import Path
from queue import SimpleQueue
from threading import Thread
from urllib.parse import urlsplit

from video_downloader.domain.errors import AppError, ErrorCode
from video_downloader.domain.models import validate_public_url
from video_downloader.infrastructure.bidi import BidiError, BidiSession
from video_downloader.infrastructure.media_probe import PREVIEW_SECONDS, is_manifest
from video_downloader.infrastructure.network_guard import PublicNetworkGuard
from video_downloader.infrastructure.runtime import (
    find_tool,
    hidden_process_options,
    remove_temporary_directory,
    temporary_directory,
)

FIREFOX_USER_AGENT = (
    "Mozilla/5.0 (X11; Linux x86_64; rv:156.0) Gecko/20100101 Firefox/156.0"
)
UBLOCK_SHA256 = "e963ebbefd12ae36d891393ff61940b8d94b605c2a8510d3749afff176d7ad7a"


@dataclass(frozen=True, slots=True)
class ResolvedMedia:
    page_url: str
    media_url: str
    title: str
    duration_seconds: int | None
    width: int | None
    height: int | None
    estimated_bytes: int | None
    user_agent: str = FIREFOX_USER_AGENT
    cookies: tuple[dict, ...] = ()
    covers: tuple[str, ...] = ()
    request_headers: tuple[tuple[str, str], ...] = ()
    # Every media address the page used, with the headers each request carried.
    candidates: tuple[tuple[str, tuple[tuple[str, str], ...]], ...] = ()
    # The source listed no resolutions, so its height cannot select a format.
    single_quality: bool = False

    def using(self, media_url: str) -> ResolvedMedia:
        """Choose another address the same page requested."""
        if media_url == self.media_url:
            return self
        # Dimensions and duration described the previously chosen element.
        return replace(self, media_url=media_url, request_headers=dict(self.candidates).get(media_url, ()),
                       duration_seconds=None, width=None, height=None, estimated_bytes=None)

    @property
    def headers(self) -> dict[str, str]:
        headers = {"Referer": self.page_url}
        if self.user_agent:
            headers["User-Agent"] = self.user_agent
        names = {"referer": "Referer", "origin": "Origin", "user-agent": "User-Agent"}
        for name, value in self.request_headers:
            if name.lower() in names:
                headers[names[name.lower()]] = value
        return headers


class _Standby:
    """A started browser that has not opened any page yet."""

    def __init__(self) -> None:
        self.address: SimpleQueue[str | None] = SimpleQueue()
        self.page: Future[dict] = Future()

    def next_address(self) -> str:
        url = self.address.get()
        if url is None:
            raise RuntimeError("The browser was not needed")
        return url


class FirefoxMediaResolver:
    """Resolve media requests in an isolated, disposable Firefox session."""

    def __init__(
        self,
        timeout_seconds: int = 30,
        network_guard: PublicNetworkGuard | None = None,
    ) -> None:
        self._timeout_seconds = timeout_seconds
        self._network_guard = network_guard or PublicNetworkGuard()
        self._standby: _Standby | None = None

    def prepare(self) -> None:
        """Start the browser while the page is checked without it. Opens no page."""
        if self._standby is not None or not find_tool("firefox"):
            return
        standby = self._standby = _Standby()

        def run() -> None:
            try:
                with self.browser_session() as (port, extension):
                    page = self._inspect_page(port, standby.next_address, extension)
                standby.page.set_result(page)
            except BaseException as exc:
                standby.page.set_exception(exc)

        # Not a daemon: closing the app must still stop Firefox and erase its profile.
        Thread(target=run, name="browser-standby").start()

    def release(self) -> None:
        """Close a prepared browser that turned out not to be needed."""
        standby, self._standby = self._standby, None
        if standby is not None:
            standby.address.put(None)

    def _open_page(self, url: str) -> dict:
        standby, self._standby = self._standby, None
        if standby is not None:
            standby.address.put(url)
            return standby.page.result()
        with self.browser_session() as (port, extension):
            return self._inspect_page(port, url, extension)

    def resolve(self, url: str, proxy_url: str | None = None) -> ResolvedMedia:
        if proxy_url:
            raise AppError(ErrorCode.VERIFICATION_REQUIRED,
                           "Browser verification is unavailable with a custom proxy.")
        self._network_guard.ensure_public(url)
        page = self._open_page(url)
        final_url = validate_public_url(str(page.get("page") or url))
        self._network_guard.ensure_public(final_url)
        manifests = set(page.get("manifests") or [])
        current = str(page.get("currentSrc") or "")
        # A blob: player streams from a playlist. Loose files seen beside it are
        # usually previews, so playlists come first and the visible file next.
        candidates = sorted(
            dict.fromkeys(str(item) for item in [current, *page.get("media", [])]
                          if str(item).startswith(("http://", "https://"))),
            key=lambda item: 0 if item in manifests or is_manifest(item) else 1 if item == current else 2,
        )
        if not candidates:
            raise AppError(
                ErrorCode.VERIFICATION_REQUIRED,
                "The page did not expose a downloadable video. It may require sign-in, "
                "an interactive check, or use a protected player. [NO_MEDIA]",
            )
        media_url = validate_public_url(candidates[0])
        self._network_guard.ensure_public(media_url)
        # Page metadata describes the main element, not a clip beside it.
        describes_media = media_url == current or current.startswith("blob:")
        hosts = {urlsplit(item).hostname for item in [final_url, *candidates]}
        headers = page.get("request_headers") or {}
        cookies = tuple(cookie for cookie in page.get("cookies", [])
                        if any(host and (host == str(cookie.get("domain", "")).lstrip(".")
                               or host.endswith("." + str(cookie.get("domain", "")).lstrip(".")))
                               for host in hosts))
        return ResolvedMedia(
            page_url=final_url, media_url=media_url,
            title=str(page.get("title") or "Video").strip() or "Video",
            duration_seconds=self._positive_int(page.get("duration")) if describes_media else None,
            width=self._positive_int(page.get("videoWidth")) if describes_media else None,
            height=self._positive_int(page.get("videoHeight")) if describes_media else None,
            estimated_bytes=None,
            user_agent=str(page.get("userAgent") or FIREFOX_USER_AGENT), cookies=cookies,
            covers=tuple(page.get("covers") or ()),
            request_headers=tuple(headers.get(media_url, {}).items()),
            candidates=tuple((item, tuple(headers.get(item, {}).items())) for item in candidates),
        )

    @contextmanager
    def browser_session(self):
        firefox = find_tool("firefox")
        if not firefox or not Path(firefox).is_file():
            raise AppError(ErrorCode.VERIFICATION_REQUIRED,
                           "Firefox is missing. Restore the complete application package. [BROWSER_MISSING]")
        profile_root = Path(tempfile.mkdtemp(prefix="videodownloader-firefox-", dir=temporary_directory()))
        profile = profile_root / "profile"
        process = None
        reader = None
        startup = {"reason": "BROWSER_STARTUP"}
        try:
            profile.mkdir()
            self._write_private_preferences(profile)
            bundled_extension = Path(__file__).resolve().parents[1] / "assets/ublock-origin-lite.xpi"
            if not bundled_extension.is_file() or hashlib.sha256(
                    bundled_extension.read_bytes()).hexdigest() != UBLOCK_SHA256:
                raise AppError(ErrorCode.VERIFICATION_REQUIRED,
                               "The ad blocker is missing or damaged. Restore the application. [BLOCKER_MISSING]")
            extension = profile_root / "ublock-origin-lite.xpi"
            shutil.copyfile(bundled_extension, extension)
            port = self._reserve_loopback_port()
            process = subprocess.Popen(
                self._firefox_command(firefox, profile, port),
                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
                env=self._isolated_environment(profile), text=True, errors="replace",
                shell=False, start_new_session=True,
                **hidden_process_options(),
            )

            def drain_errors():
                # Classify startup failures without storing paths, URLs, or page data.
                for line in process.stderr:
                    lower = line.lower()
                    if any(word in lower for word in ("operation not permitted", "permission denied",
                                                       "creating new namespace", "user namespaces")):
                        startup["reason"] = "BROWSER_SANDBOX"
                    elif any(word in lower for word in ("error while loading shared", "symbol lookup",
                                                        "version `glibc", "couldn't load xpcom")):
                        startup["reason"] = "BROWSER_DEPENDENCY"

            reader = Thread(target=drain_errors, daemon=True)
            reader.start()
            try:
                self._wait_for_port(port, process)
            except (RuntimeError, OSError) as exc:
                reader.join(timeout=0.5)
                reason = startup["reason"]
                explanation = {
                    "BROWSER_SANDBOX": "The system blocked the browser sandbox. Run --diagnose from a terminal. "
                                       "The app will not disable browser isolation.",
                    "BROWSER_DEPENDENCY": "A browser component could not load. Restore the complete application package.",
                    "BROWSER_STARTUP": "Firefox could not start. Run --diagnose from a terminal.",
                }[reason]
                raise AppError(ErrorCode.VERIFICATION_REQUIRED, f"{explanation} [{reason}]") from exc
            sandboxed_extension = Path("/tmp/videodownloader-addon.xpi") if sys.platform.startswith("linux") else extension
            yield port, sandboxed_extension
        except AppError:
            raise
        except (TimeoutError, BidiError) as exc:
            raise AppError(ErrorCode.VERIFICATION_REQUIRED,
                           "Firefox stopped responding during page inspection. Retry the link. [BROWSER_CONTROL]") from exc
        except Exception as exc:
            raise AppError(ErrorCode.VERIFICATION_REQUIRED,
                           "The browser connection failed. Run --diagnose from a terminal. [BROWSER_CONNECTION]") from exc
        finally:
            try:
                if process is not None:
                    self._stop_process(process)
                    if reader is not None:
                        reader.join(timeout=2)
                    if process.stderr:
                        process.stderr.close()
            finally:
                try:
                    remove_temporary_directory(profile_root)
                except OSError as exc:
                    raise AppError(ErrorCode.STORAGE,
                                   "The temporary browser profile could not be removed. [PROFILE_CLEANUP]") from exc

    def _inspect_page(self, port: int, url: str | Callable[[], str], extension: Path) -> dict:
        from websockets.sync.client import connect

        endpoint = f"ws://127.0.0.1:{port}/session"
        # Explicitly disable proxy discovery for the local browser control socket.
        with connect(endpoint, proxy=None, open_timeout=10, max_size=8 * 1024 * 1024) as websocket:
            request_guard = self._network_guard.ensure_public
            session = BidiSession(websocket, request_guard=request_guard)
            session.command("session.new", {"capabilities": {}})
            contexts = session.command("browsingContext.getTree", {}).get("contexts") or []
            if not contexts:
                raise BidiError("no such frame")
            context = contexts[0]["context"]
            session.command("webExtension.install", {
                "extensionData": {"type": "archivePath", "path": str(extension)},
                "moz:allowPrivateBrowsing": True,
            })
            session.command("session.subscribe", {
                "events": ["network.responseCompleted", "network.beforeRequestSent"], "contexts": [context],
            })
            if request_guard:
                session.command("network.addIntercept", {"phases": ["beforeRequestSent"]})
            address = url() if callable(url) else url
            session.command("browsingContext.navigate", {"context": context, "url": address, "wait": "none"})
            deadline = time.monotonic() + self._timeout_seconds
            page = {}
            media = []
            posters: list[str] = []
            covers: list[str] = []
            detected_at = None
            while time.monotonic() < deadline:
                try:
                    tree = session.command("browsingContext.getTree", {"root": context})
                    frames = list(tree.get("contexts") or [])
                    pending = False
                    count = 0
                    while frames:
                        frame = frames.pop(0)
                        frames.extend(frame.get("children") or [])
                        try:
                            evaluated = session.command("script.evaluate", {
                                "expression": self._page_probe_expression(),
                                "target": {"context": frame["context"]}, "awaitPromise": False,
                            })
                        except BidiError as exc:
                            if exc.code in {"no such frame", "no such handle", "unknown error"}:
                                continue  # A redirect replaced this document; inspect the next one.
                            raise
                        result = evaluated.get("result") or {}
                        if result.get("type") != "string":
                            continue
                        probe = json.loads(result.get("value") or "{}")
                        if frame["context"] == context:
                            page.update({key: probe[key] for key in ("title", "page", "userAgent") if key in probe})
                        pending = pending or bool(probe.get("pending"))
                        count += int(probe.get("count") or 0)
                        # Advertisement frames hold small players. Keep the largest.
                        if probe.get("currentSrc") and probe.get("area", 0) >= page.get("area", 0):
                            page.update({key: probe.get(key) for key in (
                                "currentSrc", "duration", "videoWidth", "videoHeight", "area")})
                        posters.extend(probe.get("posters") or [])
                        if frame["context"] == context:
                            covers.extend(probe.get("covers") or [])
                        media.extend(probe.get("media") or [])
                    media = list(dict.fromkeys(media + session.media))
                    page["media"] = media
                    page["manifests"] = [item for item in media
                                         if item in session.manifests or is_manifest(item)]
                    if media or str(page.get("currentSrc", "")).startswith(("http://", "https://")):
                        detected_at = detected_at or time.monotonic()
                        if time.monotonic() - detected_at >= self._settle_seconds(page, pending, count):
                            break
                except BidiError as exc:
                    if exc.code not in {"no such frame", "no such handle", "unknown error"}:
                        raise
                session.pump(0.25)
            # The player's own poster describes the video best, then the page metadata.
            page["covers"] = list(dict.fromkeys(posters + covers))[:6]
            page["cookies"] = session.command("storage.getCookies", {
                "partition": {"type": "context", "context": context},
            }).get("cookies") or []
            # Firefox may omit private-window cookies from storage.getCookies.
            # Retain only cookies it actually sent to the detected media requests.
            for media_url in [page.get("currentSrc")] + (page.get("media") or []):
                page["cookies"].extend(session.request_cookies.get(media_url, []))
            page["request_headers"] = session.request_headers
            try:
                session.command("session.end", {}, timeout=3)
            except Exception:
                pass  # The enclosing context always terminates the process and removes its profile.
            return page

    @classmethod
    def _settle_seconds(cls, page: dict, pending: bool, count: int) -> float:
        """How long after the first media request the page may still reveal the main video."""
        streaming = str(page.get("currentSrc") or "").startswith("blob:")
        if page.get("manifests"):
            # A long duration confirms that the main player loaded its playlist.
            return 0.5 if (cls._positive_int(page.get("duration")) or 0) > PREVIEW_SECONDS else 3
        if streaming or pending:
            return 10  # The player exists, but its playlist has not been requested yet.
        return 0.5 if count == 1 and cls._positive_int(page.get("videoHeight")) else 3

    @staticmethod
    def _page_probe_expression() -> str:
        return r"""
            (() => {
                const videos = [...document.querySelectorAll('video')];
                const shown = v => v.getClientRects().length && getComputedStyle(v).visibility !== 'hidden';
                const area = v => { const r = v.getBoundingClientRect(); return shown(v) ? r.width*r.height : 0; };
                const links = values => values.filter(Boolean).flatMap(value => {
                    try { return [new URL(value, document.baseURI).href]; } catch { return []; }
                }).filter(value => /^https?:/.test(value));
                const hasSource = v => !!(v.currentSrc || v.src || v.querySelector('source[src]'));
                // The main player is the largest one, even before it has a source.
                const main = [...videos].sort((a,b) => area(b)-area(a) || Number(b.controls)-Number(a.controls)
                    || Number(hasSource(b))-Number(hasSource(a)))[0];
                if (main && !main.__videodownloaderStarted) {
                    main.__videodownloaderStarted = true;
                    main.muted = true;
                    main.play().catch(() => {});
                }
                return JSON.stringify({
                    title: document.title, page: location.href, userAgent: navigator.userAgent,
                    count: videos.length, pending: !!main && !hasSource(main), area: main ? area(main) : 0,
                    duration: main?.duration || 0, videoWidth: main?.videoWidth || 0,
                    videoHeight: main?.videoHeight || 0, currentSrc: main?.currentSrc || '',
                    posters: links([main?.poster, main?.getAttribute('data-poster')]),
                    covers: links([...document.querySelectorAll('meta[property="og:image"], '
                        + 'meta[property="og:image:secure_url"], meta[name="og:image"], '
                        + 'meta[name="twitter:image"], meta[property="twitter:image"], '
                        + 'meta[itemprop="thumbnailUrl"], link[rel="image_src"]')].map(e => e.content || e.href)),
                    media: [...videos.flatMap(v => [v.currentSrc, ...[...v.querySelectorAll('source')].map(s => s.src)])
                            .filter(u => /^https?:/.test(u)),
                        ...performance.getEntriesByType('resource').map(e => e.name)
                            .filter(u => /\.(m3u8|mpd|mp4|webm)(?:\?|$)/i.test(u))]
                });
            })()
        """

    @staticmethod
    def _reserve_loopback_port() -> int:
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as listener:
            listener.bind(("127.0.0.1", 0))
            return int(listener.getsockname()[1])

    @staticmethod
    def _wait_for_port(port: int, process: subprocess.Popen[str]) -> None:
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            if process.poll() is not None:
                raise RuntimeError("Firefox stopped before verification began")
            try:
                with socket.create_connection(("127.0.0.1", port), timeout=0.25):
                    return
            except OSError:
                time.sleep(0.1)
        raise RuntimeError("Firefox verification did not start in time")

    @staticmethod
    def _stop_process(process: subprocess.Popen[str]) -> None:
        if os.name == "nt" and process.poll() is None:
            # Firefox owns several child processes. Terminating only its parent
            # leaves profile files open and defeats disposable-profile cleanup.
            subprocess.run(
                ["taskkill", "/PID", str(process.pid), "/T", "/F"],
                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL, timeout=10, check=False,
                **hidden_process_options(),
            )
        try:
            if os.name == "posix":
                os.killpg(process.pid, signal.SIGTERM)
            else:
                process.terminate()
        except ProcessLookupError:
            pass
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            if os.name == "posix":
                os.killpg(process.pid, signal.SIGKILL)
            else:
                process.kill()
            process.wait(timeout=5)

    @staticmethod
    def _write_private_preferences(profile: Path) -> None:
        download_directory = profile / "downloads"
        download_directory.mkdir()
        encoded_download_directory = json.dumps(str(download_directory))
        preferences = "\n".join(
            (
                'user_pref("datareporting.policy.dataSubmissionEnabled", false);',
                'user_pref("datareporting.healthreport.uploadEnabled", false);',
                'user_pref("toolkit.telemetry.enabled", false);',
                'user_pref("browser.ping-centre.telemetry", false);',
                'user_pref("browser.shell.checkDefaultBrowser", false);',
                'user_pref("browser.tabs.warnOnClose", false);',
                'user_pref("privacy.trackingprotection.enabled", true);',
                'user_pref("privacy.trackingprotection.pbmode.enabled", true);',
                'user_pref("privacy.trackingprotection.cryptomining.enabled", true);',
                'user_pref("privacy.trackingprotection.fingerprinting.enabled", true);',
                'user_pref("browser.contentblocking.category", "strict");',
                'user_pref("browser.privatebrowsing.autostart", true);',
                'user_pref("network.lna.enabled", true);',
                'user_pref("network.lna.blocking", true);',
                'user_pref("network.lna.block_trackers", true);',
                'user_pref("network.lna.etp.enabled", true);',
                'user_pref("network.lna.skip-domains", "");',
                'user_pref("media.peerconnection.enabled", false);',
                'user_pref("network.http.http3.enable", false);',
                'user_pref("network.webtransport.enabled", false);',
                'user_pref("network.prefetch-next", false);',
                'user_pref("network.dns.disablePrefetch", true);',
                'user_pref("network.predictor.enabled", false);',
                'user_pref("dom.disable_open_during_load", true);',
                'user_pref("permissions.default.desktop-notification", 2);',
                'user_pref("permissions.default.geo", 2);',
                'user_pref("permissions.default.camera", 2);',
                'user_pref("permissions.default.microphone", 2);',
                'user_pref("browser.download.folderList", 2);',
                'user_pref("browser.download.useDownloadDir", true);',
                f'user_pref("browser.download.dir", {encoded_download_directory});',
                f'user_pref("browser.download.lastDir", {encoded_download_directory});',
                'user_pref("browser.download.always_ask_before_handling_new_types", true);',
            )
        )
        (profile / "user.js").write_text(preferences + "\n", encoding="utf-8")

    @staticmethod
    def _isolated_environment(profile: Path) -> dict[str, str]:
        cache = profile / "cache"
        config = profile / "config"
        data = profile / "data"
        runtime = profile / "runtime"
        temporary = profile / "tmp"
        for directory in (cache, config, data, runtime, temporary):
            directory.mkdir()
        runtime.chmod(0o700)
        environment = {
            "HOME": str(profile),
            "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
            "LANG": os.environ.get("LANG", "C.UTF-8"),
            "LC_ALL": os.environ.get("LC_ALL", ""),
            "TZ": os.environ.get("TZ", "UTC"),
            "TMPDIR": str(temporary),
            "XDG_CACHE_HOME": str(cache),
            "XDG_CONFIG_HOME": str(config),
            "XDG_DATA_HOME": str(data),
            "XDG_RUNTIME_DIR": str(runtime),
            "MOZ_CRASHREPORTER_DISABLE": "1",
            "MOZ_DISABLE_AUTO_SAFE_MODE": "1",
        }
        if sys.platform == "win32":
            # Windows DLL loading and networking require these system locations.
            for name in ("SystemRoot", "WINDIR", "SYSTEMDRIVE", "COMSPEC"):
                if name in os.environ:
                    environment[name] = os.environ[name]
            environment.update({
                "USERPROFILE": str(profile), "APPDATA": str(config),
                "LOCALAPPDATA": str(data), "TEMP": str(temporary), "TMP": str(temporary),
            })
        return environment

    @staticmethod
    def _firefox_command(firefox: str, profile: Path, port: int) -> list[str]:
        firefox = str(Path(firefox).resolve())
        firefox_arguments = [
            firefox,
            "--headless",
            "--no-remote",
            "--profile",
            str(profile),
            "--remote-debugging-port",
            str(port),
            "about:blank",
        ]
        if os.name != "posix" or not sys.platform.startswith("linux"):
            return firefox_arguments
        # Distribution binaries can carry a required AppArmor profile (Ubuntu).
        system_bwrap = Path("/usr/bin/bwrap")
        bubblewrap = str(system_bwrap) if os.access(system_bwrap, os.X_OK) else shutil.which("bwrap")
        if not bubblewrap:
            raise AppError(
                ErrorCode.VERIFICATION_REQUIRED,
                "Secure Firefox verification requires bubblewrap on Linux.",
            )
        command = [bubblewrap, "--die-with-parent", "--new-session", "--unshare-all",
                   "--share-net", "--ro-bind", "/", "/", "--proc", "/proc", "--dev", "/dev"]
        for hidden_path in ("/tmp", "/home", "/root", "/media", "/mnt", "/run/media", "/run/user", "/opt"):
            if Path(hidden_path).exists():
                command.extend(("--tmpfs", hidden_path))
        # Fixed sandbox paths work when the package is on a USB drive, under /home,
        # or mounted read-only by AppImage. Host paths stay outside the browser.
        sandbox_profile = "/tmp/videodownloader-profile"
        browser_dir = Path(firefox).parent
        command.extend(("--ro-bind", str(browser_dir), "/opt/videodownloader-browser",
                        "--bind", str(profile), sandbox_profile,
                        "--ro-bind", str(profile.parent / "ublock-origin-lite.xpi"),
                        "/tmp/videodownloader-addon.xpi"))
        for variable, suffix in (("HOME", ""), ("XDG_CACHE_HOME", "/cache"),
                                 ("XDG_CONFIG_HOME", "/config"), ("XDG_DATA_HOME", "/data"),
                                 ("XDG_RUNTIME_DIR", "/runtime"), ("TMPDIR", "/tmp")):
            command.extend(("--setenv", variable, sandbox_profile + suffix))
        firefox_arguments[0] = "/opt/videodownloader-browser/" + Path(firefox).name
        firefox_arguments[4] = sandbox_profile
        return command + ["--"] + firefox_arguments

    @staticmethod
    def _positive_int(value) -> int | None:
        try:
            number = int(float(value))
        except (TypeError, ValueError):
            return None
        return number if number > 0 else None
