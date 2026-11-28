"""Be a quiet background app on Windows.

While SharD's window is closed it runs at below-normal priority, so anything
the person is doing wins the CPU. When it is also idle (no transfer moving)
it asks Windows for efficiency mode (EcoQoS: the leaf icon in Task Manager),
which runs its few wake-ups on efficient cores at low clock speed. A transfer
turns efficiency mode off again so speed is not lost, and when the last one
finishes the memory it used is handed back to Windows.

Only the desktop app calls ``enable()``; everywhere else (tests, the server
from source) every call here does nothing.
"""

from __future__ import annotations

import ctypes
import gc
import logging
import sys
import threading

log = logging.getLogger("shard.power")

_enabled = False
_lock = threading.Lock()
_background = False
_busy = 0

NORMAL_PRIORITY_CLASS = 0x20
BELOW_NORMAL_PRIORITY_CLASS = 0x4000
PROCESS_POWER_THROTTLING = 4  # PROCESS_INFORMATION_CLASS.ProcessPowerThrottling
THROTTLE_EXECUTION_SPEED = 0x1


class _Throttling(ctypes.Structure):
    _fields_ = [("Version", ctypes.c_ulong), ("ControlMask", ctypes.c_ulong), ("StateMask", ctypes.c_ulong)]


def _k32():
    return ctypes.windll.kernel32 if sys.platform == "win32" else None


def enable() -> None:
    global _enabled
    _enabled = _k32() is not None


def _apply() -> None:
    """Set priority and efficiency mode from the current state (lock held)."""
    if not _enabled:
        return
    k = _k32()
    proc = ctypes.c_void_p(k.GetCurrentProcess())
    try:
        k.SetPriorityClass(proc, BELOW_NORMAL_PRIORITY_CLASS if _background else NORMAL_PRIORITY_CLASS)
        eco = _background and _busy == 0
        state = _Throttling(1, THROTTLE_EXECUTION_SPEED, THROTTLE_EXECUTION_SPEED if eco else 0)
        k.SetProcessInformation(proc, PROCESS_POWER_THROTTLING, ctypes.byref(state), ctypes.sizeof(state))
    except Exception as exc:  # older Windows: no efficiency mode, priority still applies
        log.debug("Could not change power mode: %s", exc)


def set_background(on: bool) -> None:
    """The window was closed (True) or opened (False)."""
    global _background
    with _lock:
        _background = bool(on)
        _apply()
    if on:
        trim()


def busy(on: bool) -> None:
    """A transfer started (True) or the last one ended (False)."""
    global _busy
    with _lock:
        _busy = max(0, _busy + (1 if on else -1))
        idle = _busy == 0
        _apply()
    if idle and not on:
        trim()


def trim() -> None:
    """Collect garbage and give unused memory back to Windows."""
    if not _enabled:
        return
    gc.collect()
    k = _k32()
    try:  # the pages come back on their own if they are needed again
        k.SetProcessWorkingSetSizeEx(ctypes.c_void_p(k.GetCurrentProcess()),
                                     ctypes.c_size_t(-1), ctypes.c_size_t(-1), 0)
    except Exception:
        pass
