"""Keep HTTP connections open between streamed requests.

curl_cffi duplicates its curl handle for every streamed response and destroys the
copy afterwards, which costs a TCP and TLS handshake per media fragment. A long
video has hundreds of fragments, so return those handles to a pool instead.
"""
from __future__ import annotations

import threading

from curl_cffi import Curl
from curl_cffi.requests import Session

MAX_IDLE_HANDLES = 32


class _Pool:
    def __init__(self) -> None:
        self._idle: list[_PooledCurl] = []
        self._lock = threading.Lock()
        self._open = True

    def take(self) -> _PooledCurl:
        with self._lock:
            handle = self._idle.pop() if self._idle else None
        if handle is None:
            handle = _PooledCurl()
            handle.pool = self
        handle.in_use = True
        return handle

    def give_back(self, handle: _PooledCurl) -> bool:
        with self._lock:
            if not self._open or len(self._idle) >= MAX_IDLE_HANDLES:
                return False
            self._idle.append(handle)
            return True

    def close(self) -> None:
        with self._lock:
            self._open = False
            idle, self._idle = self._idle, []
        for handle in idle:
            handle.destroy()


class _PooledCurl(Curl):
    pool: _Pool | None = None
    in_use = False

    def close(self) -> None:
        if not self.in_use:
            return
        self.in_use = False
        # Reset drops headers, credentials, callbacks and proxy options while
        # libcurl keeps the live connection. It never reuses a connection for
        # another host, proxy or TLS configuration. Cookies are cleared by
        # curl_cffi before each request.
        self.clean_handles_and_buffers()
        self.reset()
        if self.pool is None or not self.pool.give_back(self):
            self.destroy()

    def destroy(self) -> None:
        self.in_use = False
        super().close()


class _TemplateCurl(Curl):
    """Carry options set before a request over to the pooled handle."""

    def __init__(self, pool: _Pool) -> None:
        self._pool = pool
        self._pending: list[tuple] = []
        super().__init__()
        self._pending.clear()

    def setopt(self, option, value):
        self._pending.append((option, value))
        return super().setopt(option, value)

    def reset(self) -> None:
        self._pending.clear()
        super().reset()

    def duphandle(self) -> Curl:
        handle = self._pool.take()
        for option, value in self._pending:
            handle.setopt(option, value)
        return handle


class PooledSession(Session):
    def __init__(self, **options) -> None:
        self._handles = _Pool()
        super().__init__(**options)

    @property
    def curl(self):
        if not isinstance(getattr(self._local, "curl", None), _TemplateCurl):
            self._local.curl = _TemplateCurl(self._handles)
        return self._local.curl

    def close(self) -> None:
        self._handles.close()
        super().close()
