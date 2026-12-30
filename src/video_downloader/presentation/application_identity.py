"""Keep native window, taskbar, and desktop launcher identity consistent."""
from __future__ import annotations

import ctypes
import subprocess
import sys
import uuid
from pathlib import Path

from PySide6.QtGui import QIcon
from PySide6.QtWidgets import QApplication

APPLICATION_ID = "jotadev27.VideoDownloader"


def configure_windows_identity() -> None:
    if sys.platform == "win32":
        # Set before Qt creates native windows. Shortcuts use the same ID so
        # Windows groups the launcher and its application under the right icon.
        shell32 = ctypes.WinDLL("shell32")
        shell32.SetCurrentProcessExplicitAppUserModelID.argtypes = [ctypes.c_wchar_p]
        shell32.SetCurrentProcessExplicitAppUserModelID.restype = ctypes.c_long
        if shell32.SetCurrentProcessExplicitAppUserModelID(APPLICATION_ID) != 0:
            raise OSError("Could not configure the Windows application identity")


class _PropertyKey(ctypes.Structure):
    _fields_ = [("format", ctypes.c_ubyte * 16), ("identifier", ctypes.c_ulong)]


class _TextProperty(ctypes.Structure):
    # PROPVARIANT holding VT_LPWSTR. The union is two pointers wide.
    _fields_ = [("kind", ctypes.c_ushort), ("reserved", ctypes.c_ushort * 3),
                ("text", ctypes.c_wchar_p), ("padding", ctypes.c_void_p)]


def relaunch_command() -> str | None:
    """Return a command that opens this app, or None when only Python could be offered."""
    if getattr(sys, "frozen", False):
        return subprocess.list2cmdline([sys.executable])
    launcher = Path(sys.executable).with_name("videodownloader.exe")
    return subprocess.list2cmdline([str(launcher)]) if launcher.is_file() else None


def configure_taskbar_entry(window_id: int, assets: Path) -> bool:
    """Name the taskbar entry after the app instead of the program hosting it.

    When the app runs from source its process is python.exe, so the taskbar menu
    would offer "Python" and start an interpreter.
    """
    command = relaunch_command() if sys.platform == "win32" else None
    if command is None:
        return False
    app_model = uuid.UUID("9F4C2855-9F79-4B39-A8D0-E1D42DE1D5F3").bytes_le
    interface = uuid.UUID("886D8EEB-8CF2-4446-8D02-CDBA1DBDCF99").bytes_le
    store = ctypes.c_void_p()
    get_store = ctypes.WinDLL("shell32").SHGetPropertyStoreForWindow
    get_store.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.POINTER(ctypes.c_void_p)]
    get_store.restype = ctypes.c_long
    if get_store(window_id, interface, ctypes.byref(store)) != 0:
        return False
    methods = ctypes.cast(ctypes.cast(store, ctypes.POINTER(ctypes.c_void_p))[0],
                          ctypes.POINTER(ctypes.c_void_p))
    # IPropertyStore: Release is entry 2, SetValue 6 and Commit 7.
    release = ctypes.WINFUNCTYPE(ctypes.c_ulong, ctypes.c_void_p)(methods[2])
    set_value = ctypes.WINFUNCTYPE(ctypes.c_long, ctypes.c_void_p, ctypes.POINTER(_PropertyKey),
                                   ctypes.POINTER(_TextProperty))(methods[6])
    commit = ctypes.WINFUNCTYPE(ctypes.c_long, ctypes.c_void_p)(methods[7])
    try:
        # RelaunchCommand 2, RelaunchIconResource 3, RelaunchDisplayName 4, ID 5.
        values = {5: APPLICATION_ID, 2: command, 4: "VideoDownloader",
                  3: f"{assets / 'VideoDownloader.ico'},0"}
        for identifier, text in values.items():
            key = _PropertyKey((ctypes.c_ubyte * 16)(*app_model), identifier)
            if set_value(store, ctypes.byref(key), ctypes.byref(_TextProperty(31, text=text))) != 0:
                return False
        return commit(store) == 0
    finally:
        release(store)


def configure_application_icon(application: QApplication, assets: Path) -> None:
    icon = QIcon(str(assets / "desktop-icon.svg"))
    if icon.isNull():
        raise RuntimeError("The application icon is missing")
    application.setWindowIcon(icon)
    application.setDesktopFileName("videodownloader")
