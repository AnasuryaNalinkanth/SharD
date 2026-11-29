"""Activity log: what happened in this SharD library, for the Activity page.

Security-relevant events only (sign-in, bot connect, uploads, downloads,
deletes, share links, folder sync, key changes, restores, updates), recorded
on this PC as they happen. Opening a file in the viewer is not logged, and
neither is each file folder sync uploads (the sync itself is). SharD can't
see when someone opens a link you shared, so only links you create, revoke
or open yourself appear.

Storage: append-only text files under ``<user>/activity/``, one entry per
line, each line ``base64(b"SHDA1" + key_id (16 ascii hex) + sealed(json))``
where ``sealed`` is AES-256-GCM under the master key named by ``key_id``
(the same scheme as the file-list backup in ``backup.py``, with its own
associated data). The log keeps the last ``2 * SEGMENT`` entries: when the
current file reaches ``SEGMENT`` lines it becomes ``activity.1.log`` (the
previous one is dropped) and a new file starts.

The whole log is also one entry of the encrypted file-list backup in
#shard-index (``"kind": "activity"``), so it comes back on a new PC with the
recovery key.
"""

from __future__ import annotations

import base64
import json
import logging
import os
import threading
import time
import uuid
from collections.abc import Callable, Iterable
from datetime import datetime
from pathlib import Path

from cryptography.exceptions import InvalidTag

log = logging.getLogger("shard.activity")

MAGIC = b"SHDA1"
AAD = b"shard:activity:v1"
SEGMENT = 2_500  # entries per file; two files are kept (5,000 entries)
MAX_ENTRIES = 2 * SEGMENT
MAX_TEXT = 300

# type -> category (the Activity page's filter chips)
TYPES: dict[str, str] = {
    "sign_in": "account",
    "sign_out": "account",
    "bot_connected": "account",
    "bot_reconnected": "account",
    "upload": "files",
    "download": "files",
    "trash": "files",
    "restore": "files",
    "delete": "files",
    "empty_trash": "files",
    "share_created": "sharing",
    "share_revoked": "sharing",
    "share_expired": "sharing",
    "link_opened": "sharing",
    "link_saved": "sharing",
    "sync_started": "sync",
    "sync_stopped": "sync",
    "sync_paused": "sync",
    "sync_resumed": "sync",
    "peer_settings": "sync",
    "key_changed": "security",
    "key_change_started": "security",
    "files_reencrypted": "security",
    "recovery_key_viewed": "security",
    "recovery_key_added": "security",
    "library_restored": "security",
    "app_updated": "app",
}
CATEGORIES = ("account", "files", "sharing", "sync", "security", "app")


def human_size(n: int | float) -> str:
    n = float(n or 0)
    for unit in ("bytes", "KB", "MB", "GB"):
        if n < 1000 or unit == "GB":
            if unit == "bytes":
                return f"{int(n)} byte" + ("" if int(n) == 1 else "s")
            return f"{n:.1f} {unit}".replace(".0 ", " ")
        n /= 1000
    return f"{n:.1f} TB"


def short_date(ts: float) -> str:
    """``Dec 5`` in this PC's time zone (SharD runs on the user's own PC)."""
    d = datetime.fromtimestamp(ts)
    return f"{d.strftime('%b')} {d.day}"


def quoted(name: str) -> str:
    name = (name or "").replace("\n", " ").strip()
    return f"'{name[:80]}…'" if len(name) > 80 else f"'{name}'"


class ActivityLog:
    def __init__(self, root: Path | str, keyring: Callable[[], object | None],
                 now: Callable[[], float] = time.time) -> None:
        """``keyring`` returns the library's Keyring (or None: entries are then
        stored unsealed, which only happens in tests with encryption off)."""
        self.root = Path(root)
        self.root.mkdir(parents=True, exist_ok=True)
        self._keyring = keyring
        self.now = now
        self._lock = threading.Lock()
        self.on_change: Callable[[], None] | None = None  # e.g. mark the backup entry dirty
        self._count = self._line_count(self.current)

    @property
    def current(self) -> Path:
        return self.root / "activity.log"

    @property
    def previous(self) -> Path:
        return self.root / "activity.1.log"

    @staticmethod
    def _line_count(path: Path) -> int:
        try:
            with open(path, "rb") as f:
                return sum(1 for line in f if line.strip())
        except FileNotFoundError:
            return 0

    # --- sealing -------------------------------------------------------------

    def _seal(self, entry: dict, key=None) -> bytes:
        kr = self._keyring()
        key = key or (kr.primary if kr is not None else None)
        body = json.dumps(entry, separators=(",", ":")).encode()
        if key is None:
            return base64.b64encode(b"PLAIN" + body)
        return base64.b64encode(MAGIC + key.key_id.encode() + key.seal(body, AAD))

    def _open(self, line: bytes) -> dict | None:
        try:
            raw = base64.b64decode(line.strip(), validate=True)
            if raw.startswith(b"PLAIN"):
                return json.loads(raw[5:])
            if not raw.startswith(MAGIC) or len(raw) < len(MAGIC) + 16:
                return None
            kr = self._keyring()
            if kr is None:
                return None
            key = kr.get(raw[len(MAGIC) : len(MAGIC) + 16].decode("ascii", "replace"))
            entry = json.loads(key.open(raw[len(MAGIC) + 16 :], AAD))
            return entry if isinstance(entry, dict) else None
        except (ValueError, InvalidTag, KeyError, TypeError) as exc:
            # a key this PC doesn't have, or a damaged line: skipped, never fatal
            log.debug("Skipping activity entry: %s", exc)
            return None
        except Exception as exc:  # MissingKeyError and friends
            log.debug("Skipping activity entry: %s", exc)
            return None

    # --- writing -------------------------------------------------------------

    def record(self, type_: str, text: str, **details) -> dict | None:
        """Add an entry. Never raises: the log must not break the action it describes."""
        if type_ not in TYPES:
            raise ValueError(f"unknown activity type {type_!r}")
        entry = {"id": uuid.uuid4().hex, "at": self.now(), "type": type_,
                 "text": text[:MAX_TEXT], "details": details}
        try:
            line = self._seal(entry)
            with self._lock:
                if self._count >= SEGMENT:
                    os.replace(self.current, self.previous)
                    self._count = 0
                with open(self.current, "ab") as f:
                    f.write(line + b"\n")
                    f.flush()
                    os.fsync(f.fileno())
                self._count += 1
        except Exception as exc:
            log.warning("Could not record activity (%s): %s", type_, exc)
            return None
        if self.on_change:
            try:
                self.on_change()
            except Exception as exc:
                log.warning("Activity change hook failed: %s", exc)
        return entry

    def _rewrite(self, entries: list[dict], key=None) -> None:
        """Replace the whole log (merge after a restore, or a new master key).
        Each file is written to a temp file and swapped in, newest file last."""
        entries = sorted(entries, key=lambda e: e.get("at", 0))[-MAX_ENTRIES:]
        older, newer = entries[:-SEGMENT] if len(entries) > SEGMENT else [], entries[-SEGMENT:]
        for path, part in ((self.previous, older), (self.current, newer)):
            tmp = path.with_suffix(".tmp")
            with open(tmp, "wb") as f:
                for e in part:
                    f.write(self._seal(e, key) + b"\n")
                f.flush()
                os.fsync(f.fileno())
            os.replace(tmp, path)
        self._count = len(newer)

    # --- reading -------------------------------------------------------------

    def _read(self) -> tuple[list[dict], int]:
        out, skipped = [], 0
        for path in (self.previous, self.current):
            try:
                with open(path, "rb") as f:
                    for line in f:
                        if not line.strip():
                            continue
                        e = self._open(line)
                        if e is None:
                            skipped += 1
                        else:
                            out.append(e)
            except FileNotFoundError:
                continue
        return out, skipped

    def entries(self) -> list[dict]:
        """Every readable entry, oldest first."""
        with self._lock:
            return self._read()[0]

    def query(self, types: Iterable[str] = (), categories: Iterable[str] = (),
              since: float | None = None, until: float | None = None,
              q: str = "", limit: int = 500, before: float | None = None) -> dict:
        """Newest first. ``since``/``until`` are timestamps (inclusive);
        ``before`` pages back (entries strictly older than it)."""
        types, categories = set(types), set(categories)
        words = [w for w in (q or "").casefold().split() if w]
        with self._lock:
            entries, skipped = self._read()
        out = []
        for e in reversed(entries):
            at = float(e.get("at") or 0)
            if types and e.get("type") not in types:
                continue
            if categories and TYPES.get(e.get("type", ""), "") not in categories:
                continue
            if since is not None and at < since:
                continue
            if until is not None and at > until:
                continue
            if before is not None and at >= before:
                continue
            if words and not all(w in str(e.get("text", "")).casefold() for w in words):
                continue
            out.append({**e, "category": TYPES.get(e.get("type", ""), "app")})
        limit = max(1, min(int(limit), MAX_ENTRIES))
        return {"entries": out[:limit], "total": len(out), "more": len(out) > limit,
                "unreadable": skipped}

    # --- backup (a table in backup.py's sense) ------------------------------

    def export(self) -> list[dict]:
        return self.entries()

    def merge(self, entries: list) -> int:
        """Add entries from a backup that aren't here yet; returns how many."""
        if not isinstance(entries, list):
            return 0
        with self._lock:
            mine, _ = self._read()
            have = {e.get("id") for e in mine}
            new = [e for e in entries if isinstance(e, dict) and isinstance(e.get("id"), str)
                   and e.get("type") in TYPES and e["id"] not in have]
            if new:
                self._rewrite(mine + new)
        return len(new)

    def reseal(self, key) -> int:
        """Seal every entry again with ``key`` (after a new master key). Entries
        no key on this PC can read are dropped. Returns how many were kept."""
        with self._lock:
            entries, _ = self._read()
            self._rewrite(entries, key)
            return len(entries)

    def sealed_with(self) -> set[str]:
        """Key ids the stored entries are sealed with (for checks and tests)."""
        ids: set[str] = set()
        for path in (self.previous, self.current):
            try:
                for line in path.read_bytes().splitlines():
                    raw = base64.b64decode(line.strip() or b"")
                    if raw.startswith(MAGIC):
                        ids.add(raw[len(MAGIC) : len(MAGIC) + 16].decode("ascii", "replace"))
            except (FileNotFoundError, ValueError):
                continue
        return ids
