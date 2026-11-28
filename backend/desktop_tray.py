"""SharD's Windows tray icon, "start with Windows" and single-instance helpers.

Closing the window only hides it: the local server, transfers and folder
sync keep running, and the tray icon (pystray) offers Open, Sync now,
Pause sync, Start with Windows and Quit. Starting SharD again while it runs
in the tray just shows the window of the running copy (a named Windows
event, no network port involved).
"""

from __future__ import annotations

import ctypes
import logging
import sys
import threading
from typing import Callable

log = logging.getLogger("shard.tray")

RUN_KEY = r"Software\Microsoft\Windows\CurrentVersion\Run"
RUN_NAME = "SharD"
APPROVED_KEY = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run"
SHOW_EVENT = "Local\\SharD-show-window"
ACCENT = (10, 108, 100, 255)


# --- start with Windows (HKCU Run key; no admin rights needed) ------------------------

def autostart_command() -> str | None:
    """The command Windows runs at sign-in, or None when running from source."""
    if not getattr(sys, "frozen", False):
        return None
    return f'"{sys.executable}" --tray'


def _disabled_in_task_manager() -> bool:
    """Task Manager's Startup apps tab (and Settings > Apps > Startup) keep the
    Run value but mark it off here: first byte even = enabled, odd = disabled."""
    import winreg

    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, APPROVED_KEY) as k:
            value, _ = winreg.QueryValueEx(k, RUN_NAME)
    except OSError:
        return False
    return bool(value) and bool(value[0] & 1)


def get_autostart() -> bool | None:
    cmd = autostart_command()
    if cmd is None:
        return None
    import winreg

    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, RUN_KEY) as k:
            value, _ = winreg.QueryValueEx(k, RUN_NAME)
    except OSError:
        return False
    return str(value).strip().lower() == cmd.lower() and not _disabled_in_task_manager()


def set_autostart(on: bool) -> bool | None:
    cmd = autostart_command()
    if cmd is None:
        return None
    import winreg

    with winreg.CreateKey(winreg.HKEY_CURRENT_USER, RUN_KEY) as k:
        if on:
            winreg.SetValueEx(k, RUN_NAME, 0, winreg.REG_SZ, cmd)
        else:
            try:
                winreg.DeleteValue(k, RUN_NAME)
            except FileNotFoundError:
                pass
    with winreg.CreateKey(winreg.HKEY_CURRENT_USER, APPROVED_KEY) as k:
        if on:  # also clear a "Disabled" set earlier in Task Manager
            winreg.SetValueEx(k, RUN_NAME, 0, winreg.REG_BINARY, b"\x02" + b"\x00" * 11)
        else:
            try:
                winreg.DeleteValue(k, RUN_NAME)
            except FileNotFoundError:
                pass
    return get_autostart()


def autostart_first_run(data_dir) -> None:
    """Start with Windows is on by default: turn it on the first time the .exe
    runs, then never again, so turning it off (in SharD or Task Manager) sticks."""
    from pathlib import Path

    if autostart_command() is None:
        return
    marker = Path(data_dir) / "autostart-default-applied"
    if marker.exists():
        return
    try:
        set_autostart(True)
        marker.parent.mkdir(parents=True, exist_ok=True)
        marker.write_text("1", encoding="utf-8")
    except OSError as exc:
        log.warning("Could not turn on Start with Windows: %s", exc)


# --- single instance ----------------------------------------------------------------------

_k32 = ctypes.windll.kernel32 if sys.platform == "win32" else None
_event_handle = None  # kept open for the life of the process


def show_running_copy() -> bool:
    """If SharD is already running, ask it to show its window and return True."""
    if _k32 is None:
        return False
    _k32.OpenEventW.restype = ctypes.c_void_p
    h = _k32.OpenEventW(0x0002, False, SHOW_EVENT)  # EVENT_MODIFY_STATE
    if not h:
        return False
    _k32.SetEvent(ctypes.c_void_p(h))
    _k32.CloseHandle(ctypes.c_void_p(h))
    return True


def listen_for_show(on_show: Callable[[], None]) -> None:
    """Call ``on_show`` whenever another launch asks this copy to show itself."""
    global _event_handle
    if _k32 is None:
        return
    _k32.CreateEventW.restype = ctypes.c_void_p
    _event_handle = _k32.CreateEventW(None, False, False, SHOW_EVENT)  # auto-reset
    if not _event_handle:
        return

    def wait() -> None:
        while True:
            if _k32.WaitForSingleObject(ctypes.c_void_p(_event_handle), 0xFFFFFFFF) != 0:
                return
            try:
                on_show()
            except Exception:
                log.exception("Could not show the window")

    threading.Thread(target=wait, name="shard-show", daemon=True).start()


# --- tray icon ------------------------------------------------------------------------------

def _icon_image():
    from PIL import Image, ImageDraw

    size, s = 64, 2
    im = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    d = ImageDraw.Draw(im)
    d.rounded_rectangle((0, 0, size - 1, size - 1), radius=8 * s, fill=ACCENT)
    pts = [(19.5, 6), (9, 15), (16, 15), (12.5, 26), (23, 17), (16, 17)]
    d.polygon([(x * s, y * s) for x, y in pts], fill=(255, 255, 255, 255))
    return im


class Tray:
    """The tray icon. ``sync`` returns the signed-in library's FolderSync (or None)."""

    def __init__(self, on_open: Callable[[], None], on_quit: Callable[[], None], sync: Callable[[], object]) -> None:
        self.on_open, self.on_quit, self.sync = on_open, on_quit, sync
        self.icon = None
        self._told = False

    def start(self) -> bool:
        try:
            import pystray
        except ImportError:
            log.warning("pystray is not installed: no tray icon")
            return False
        item, menu = pystray.MenuItem, pystray.Menu

        def paused(_item=None) -> bool:
            s = self.sync()
            return bool(s and s.paused_all)

        def toggle_pause(*_):
            s = self.sync()
            if s:
                s.set_paused_all(not s.paused_all)

        def sync_now(*_):
            s = self.sync()
            if s:
                s.kick()

        def toggle_autostart(*_):
            try:
                set_autostart(not get_autostart())
            except OSError as exc:
                log.warning("Could not change Start with Windows: %s", exc)

        items = [
            item("Open SharD", lambda *_: self.on_open(), default=True),
            item("Sync now", sync_now, enabled=lambda _i: self.sync() is not None),
            item("Pause sync", toggle_pause, checked=paused, enabled=lambda _i: self.sync() is not None),
        ]
        if autostart_command() is not None:
            items.append(item("Start with Windows", toggle_autostart, checked=lambda _i: bool(get_autostart())))
        items += [menu.SEPARATOR, item("Quit SharD", lambda *_: self.on_quit())]
        self.icon = pystray.Icon("SharD", _icon_image(), "SharD", menu(*items))
        self.icon.run_detached()
        return True

    def hidden_to_tray(self) -> None:
        """Say once per run where the window went."""
        if self.icon is None or self._told:
            return
        self._told = True
        try:
            self.icon.notify("SharD is still running here. Right-click the icon for options, or Quit SharD to close it.",
                             "SharD keeps syncing in the tray")
        except Exception:
            pass

    def stop(self) -> None:
        if self.icon is not None:
            try:
                self.icon.stop()
            except Exception:
                pass
