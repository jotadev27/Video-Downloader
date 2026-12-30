import sys
from pathlib import Path
from unittest.mock import patch

import pytest

from video_downloader import main
from video_downloader.presentation import application_identity


def test_asset_lookup_survives_pyinstaller_moving_the_entry_script():
    # PyInstaller executes main.py at the bundle root while package assets live
    # under video_downloader/. Entry-script-relative lookup silently loses icons.
    with patch.object(main, "__file__", str(Path("build/_internal/main.py"))):
        assert main.asset_path("desktop-icon.svg").is_file()


@pytest.mark.skipif(sys.platform != "win32", reason="Windows taskbar integration")
def test_taskbar_entry_opens_the_app_and_never_a_bare_interpreter(tmp_path, monkeypatch):
    monkeypatch.setattr(sys, "executable", str(tmp_path / "python.exe"))
    assert application_identity.relaunch_command() is None
    (tmp_path / "videodownloader.exe").touch()
    command = application_identity.relaunch_command()
    assert command.endswith("videodownloader.exe") and "python" not in Path(command).name


@pytest.mark.skipif(sys.platform != "win32", reason="Windows taskbar integration")
def test_missing_launcher_leaves_the_window_unchanged(monkeypatch):
    monkeypatch.setattr(application_identity, "relaunch_command", lambda: None)
    assert not application_identity.configure_taskbar_entry(0, Path())
