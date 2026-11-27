"""Check GitHub for a newer SharD release, and install it.

Checking asks GitHub's public API for the latest release of
``AnasuryaNalinkanth/SharD`` (no account or token). Installing downloads that
release's ``SharD.exe`` asset over HTTPS, checks it against the SHA-256 GitHub
publishes for the asset (refusing an asset without one), and swaps it in next
to the running exe:

1. ``SharD.exe`` (running) is renamed to ``SharD.old.exe``; Windows allows
   renaming a running program, just not overwriting it.
2. The new file is moved to ``SharD.exe`` (if that fails, the old one is put
   back).
3. A small detached ``cmd`` waits about three seconds and starts the new exe, and
   this process exits. The next start deletes ``SharD.old.exe``.

Trust: an update is whatever the owner of that GitHub repository publishes
as the latest release. The hash check catches a broken or swapped download,
not a bad release.
"""

from __future__ import annotations

import hashlib
import logging
import os
import re
import subprocess
import sys
import threading
import time
from collections.abc import Callable
from pathlib import Path
from urllib.parse import urlparse

import httpx

from app import __version__

log = logging.getLogger("shard.updates")

REPO = "AnasuryaNalinkanth/SharD"
API_LATEST = f"https://api.github.com/repos/{REPO}/releases/latest"
RELEASES_PAGE = f"https://github.com/{REPO}/releases"
ASSET_NAME = "SharD.exe"
DOWNLOAD_HOSTS = {"github.com", "objects.githubusercontent.com", "release-assets.githubusercontent.com"}
MAX_EXE_BYTES = 300 * 1024 * 1024
CACHE_SECONDS = 600
_VER_RE = re.compile(r"^v?(\d+)\.(\d+)\.(\d+)$")
USER_AGENT = f"SharD-updater/{__version__}"


class UpdateError(Exception):
    """Shown to the user."""


def parse_version(text: str) -> tuple[int, int, int] | None:
    m = _VER_RE.fullmatch((text or "").strip())
    return tuple(int(x) for x in m.groups()) if m else None  # type: ignore[return-value]


def running_exe() -> Path | None:
    """The SharD.exe this process runs from (None when run from source)."""
    return Path(sys.executable).resolve() if getattr(sys, "frozen", False) else None


def remove_old_exe(exe: Path | None = None) -> None:
    exe = exe or running_exe()
    if exe is not None:
        try:
            exe.with_name(exe.stem + ".old.exe").unlink(missing_ok=True)
        except OSError:  # still locked; next start tries again
            pass


class Updater:
    def __init__(
        self,
        current: str = __version__,
        exe: Path | None = None,
        client: Callable[[], httpx.Client] | None = None,
        restart: Callable[[Path], None] | None = None,
    ) -> None:
        self.current = current
        self.exe = exe if exe is not None else running_exe()
        self._client = client or (lambda: httpx.Client(
            timeout=30, follow_redirects=True, headers={"User-Agent": USER_AGENT}))
        self.restart = restart or restart_into
        self._cached: tuple[float, dict, dict] | None = None
        self._lock = threading.Lock()

    def _latest(self, fresh: bool) -> tuple[dict, dict]:
        if self._cached and not fresh and time.time() - self._cached[0] < CACHE_SECONDS:
            return self._cached[1], self._cached[2]
        try:
            with self._client() as c:
                r = c.get(API_LATEST, headers={"Accept": "application/vnd.github+json"})
        except httpx.HTTPError as exc:
            raise UpdateError("Couldn't reach GitHub to check for updates") from exc
        if r.status_code == 404:
            raise UpdateError("No SharD releases have been published yet")
        if r.status_code != 200:
            raise UpdateError(f"GitHub answered {r.status_code} when checking for updates")
        release = r.json()
        asset = next((a for a in release.get("assets") or [] if a.get("name") == ASSET_NAME), {})
        info = {
            "current": self.current,
            "latest": str(release.get("tag_name") or "").lstrip("v"),
            "notes": str(release.get("body") or "")[:4000],
            "url": release.get("html_url") or RELEASES_PAGE,
            "published_at": release.get("published_at"),
        }
        latest, mine = parse_version(info["latest"]), parse_version(self.current)
        info["update_available"] = bool(latest and mine and latest > mine)
        info["can_install"] = bool(info["update_available"] and asset and self.exe is not None)
        self._cached = (time.time(), info, asset)
        return info, asset

    def check(self, fresh: bool = False) -> dict:
        return dict(self._latest(fresh)[0])

    def install(self) -> dict:
        """Download, verify and swap in the new exe, then restart into it."""
        if not self._lock.acquire(blocking=False):
            raise UpdateError("An update is already being installed")
        try:
            info, asset = self._latest(fresh=True)
            if not info["update_available"]:
                raise UpdateError("You already have the latest SharD")
            if self.exe is None:
                raise UpdateError("Updates install only in SharD.exe. Download it from the releases page.")
            if not asset:
                raise UpdateError("That release has no SharD.exe to download")
            digest = str(asset.get("digest") or "")
            if not re.fullmatch(r"sha256:[0-9a-f]{64}", digest):
                raise UpdateError("GitHub didn't publish a checksum for that SharD.exe, so it won't be installed")
            url = str(asset.get("browser_download_url") or "")
            u = urlparse(url)
            if u.scheme != "https" or u.hostname not in DOWNLOAD_HOSTS:
                raise UpdateError("Unexpected download address for the update")
            size = int(asset.get("size") or 0)
            if not 0 < size <= MAX_EXE_BYTES:
                raise UpdateError("The update has an unexpected size")

            part = self.exe.with_name(".SharD-update.part")
            try:
                self._download(url, part, size, digest.split(":", 1)[1])
                self._swap(part)
            finally:
                part.unlink(missing_ok=True)
            log.info("Updated SharD %s -> %s; restarting", self.current, info["latest"])
            self.restart(self.exe)
            return {"installed": info["latest"]}
        finally:
            self._lock.release()

    def _download(self, url: str, dest: Path, size: int, sha256: str) -> None:
        h = hashlib.sha256()
        got = 0
        try:
            with self._client() as c, c.stream("GET", url) as r:
                final = urlparse(str(r.url))
                if r.status_code != 200 or final.scheme != "https" or final.hostname not in DOWNLOAD_HOSTS:
                    raise UpdateError(f"Downloading the update failed ({r.status_code})")
                with open(dest, "wb") as out:
                    for block in r.iter_bytes(1024 * 1024):
                        got += len(block)
                        if got > size:
                            raise UpdateError("The update download is larger than expected")
                        h.update(block)
                        out.write(block)
        except httpx.HTTPError as exc:
            raise UpdateError("The update download was interrupted") from exc
        except PermissionError as exc:
            raise UpdateError(
                f"SharD can't write next to {self.exe.name}. Move it to a folder you can write to, "
                "or download the update from the releases page."
            ) from exc
        if got != size or h.hexdigest() != sha256:
            raise UpdateError("The downloaded update didn't match its checksum, so it wasn't installed")

    def _swap(self, new: Path) -> None:
        old = self.exe.with_name(self.exe.stem + ".old.exe")
        old.unlink(missing_ok=True)
        os.replace(self.exe, old)
        try:
            os.replace(new, self.exe)
        except OSError:
            os.replace(old, self.exe)
            raise


def restart_into(exe: Path) -> None:
    """Start ``exe`` after this process has exited (it frees the port), then exit."""
    flags = getattr(subprocess, "DETACHED_PROCESS", 0) | getattr(subprocess, "CREATE_NO_WINDOW", 0)
    subprocess.Popen(  # noqa: S603 - fixed command, our own exe path
        # ping as the wait: `timeout` fails at once without a console
        ["cmd", "/c", "ping", "-n", "4", "127.0.0.1", ">nul", "&", "start", "", str(exe)],
        creationflags=flags, close_fds=True,
    )
    threading.Timer(0.5, lambda: os._exit(0)).start()
