"""Start with Windows: the HKCU Run value and Task Manager's on/off flag.
Uses a test value name, so the real SharD entry is never touched."""

from __future__ import annotations

import sys

import pytest

winreg = pytest.importorskip("winreg")
import desktop_tray as t  # noqa: E402


@pytest.fixture
def fake_exe(monkeypatch):
    monkeypatch.setattr(t, "RUN_NAME", "SharD-pytest")
    monkeypatch.setattr(sys, "frozen", True, raising=False)
    monkeypatch.setattr(sys, "executable", r"C:\Apps\SharD.exe")
    yield
    t.set_autostart(False)


def _approved(value: bytes) -> None:
    with winreg.CreateKey(winreg.HKEY_CURRENT_USER, t.APPROVED_KEY) as k:
        winreg.SetValueEx(k, t.RUN_NAME, 0, winreg.REG_BINARY, value)


def test_from_source_has_no_autostart(monkeypatch):
    monkeypatch.delattr(sys, "frozen", raising=False)
    assert t.get_autostart() is None and t.set_autostart(True) is None


def test_on_off_and_task_manager_disable(fake_exe):
    assert t.get_autostart() is False
    assert t.set_autostart(True) is True
    with winreg.OpenKey(winreg.HKEY_CURRENT_USER, t.RUN_KEY) as k:
        assert winreg.QueryValueEx(k, t.RUN_NAME)[0] == r'"C:\Apps\SharD.exe" --tray'
    _approved(b"\x03" + b"\x00" * 11)  # what Task Manager writes for "Disable"
    assert t.get_autostart() is False
    assert t.set_autostart(True) is True  # turning it on in SharD clears that
    assert t.set_autostart(False) is False


def test_default_on_only_once(fake_exe, tmp_path):
    t.autostart_first_run(tmp_path)
    assert t.get_autostart() is True
    t.set_autostart(False)  # the user turns it off
    t.autostart_first_run(tmp_path)  # next launch
    assert t.get_autostart() is False
