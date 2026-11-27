"""Folders: a small per-user table of {id: name, parent, times}.

Files point at a folder through ``Manifest.folder_id`` ("" is the top level).
Folders hold no pieces, so they live in one JSON file next to the manifests
and are backed up as a single encrypted entry in #shard-index (see backup.py).

A folder in the trash hides everything under it. Restoring brings the whole
subtree back; emptying the trash deletes it for good.
"""

from __future__ import annotations

import json
import os
import re
import threading
import time
import uuid
from pathlib import Path

_ID_RE = re.compile(r"^[0-9a-f]{32}$")
MAX_DEPTH = 32


class FolderError(ValueError):
    """Bad folder request (unknown id, loop, moving into the trash...)."""


class UnknownFolderError(FolderError, KeyError):
    pass


def valid_folder_id(folder_id: object) -> bool:
    return isinstance(folder_id, str) and bool(_ID_RE.fullmatch(folder_id))


class FolderStore:
    def __init__(self, path: Path | str) -> None:
        self.path = Path(path)
        self._lock = threading.RLock()
        self._data: dict[str, dict] = self._read()

    # --- persistence ----------------------------------------------------------

    def _read(self) -> dict[str, dict]:
        try:
            raw = json.loads(self.path.read_text(encoding="utf-8"))
        except (FileNotFoundError, ValueError):
            return {}
        out = {}
        for fid, f in (raw.get("folders") or {}).items():
            if valid_folder_id(fid) and isinstance(f, dict) and isinstance(f.get("name"), str):
                out[fid] = {
                    "name": f["name"],
                    "parent": f.get("parent") if valid_folder_id(f.get("parent")) else "",
                    "created_at": float(f.get("created_at") or 0),
                    "updated_at": float(f.get("updated_at") or 0),
                    "trashed_at": float(f["trashed_at"]) if f.get("trashed_at") else None,
                }
        return out

    def _write(self) -> None:
        self.path.parent.mkdir(parents=True, exist_ok=True)
        tmp = self.path.with_suffix(".tmp")
        tmp.write_text(json.dumps({"v": 1, "folders": self._data}, indent=1), encoding="utf-8")
        os.replace(tmp, self.path)

    # --- reading --------------------------------------------------------------

    def export(self) -> dict[str, dict]:
        with self._lock:
            return {k: dict(v) for k, v in self._data.items()}

    def get(self, folder_id: str) -> dict:
        with self._lock:
            try:
                return dict(self._data[folder_id])
            except KeyError:
                raise UnknownFolderError(folder_id) from None

    def exists(self, folder_id: str) -> bool:
        return folder_id in self._data

    def chain(self, folder_id: str) -> list[str]:
        """Ids from ``folder_id`` up to the top level (self first). A broken
        link ends the chain, so a file there shows at the top level."""
        out: list[str] = []
        with self._lock:
            cur = folder_id
            while cur and cur in self._data and cur not in out and len(out) < MAX_DEPTH:
                out.append(cur)
                cur = self._data[cur]["parent"]
        return out

    def in_trash(self, folder_id: str) -> bool:
        """The folder, or one above it, is in the trash."""
        with self._lock:
            return any(self._data[f]["trashed_at"] for f in self.chain(folder_id))

    def resolve(self, folder_id: str) -> str:
        """Where a file with this folder id actually shows: the id, or "" when
        the folder no longer exists."""
        return folder_id if folder_id in self._data else ""

    def path_of(self, folder_id: str) -> str:
        with self._lock:
            return "/".join(self._data[f]["name"] for f in reversed(self.chain(folder_id)))

    def descendants(self, folder_id: str) -> set[str]:
        """The folder and every folder below it."""
        with self._lock:
            return {f for f in self._data if folder_id in self.chain(f)}

    # --- changes --------------------------------------------------------------

    def _check_parent(self, parent: str, moving: str | None = None) -> None:
        if not parent:
            return
        if parent not in self._data:
            raise UnknownFolderError(parent)
        if self.in_trash(parent):
            raise FolderError("That folder is in the trash")
        chain = self.chain(parent)
        if moving and moving in chain:
            raise FolderError("A folder can't go inside itself")
        if len(chain) >= MAX_DEPTH - 1:
            raise FolderError("Folders are nested too deep")

    def create(self, name: str, parent: str = "") -> str:
        with self._lock:
            self._check_parent(parent)
            fid = uuid.uuid4().hex
            now = time.time()
            self._data[fid] = {"name": name, "parent": parent, "created_at": now,
                               "updated_at": now, "trashed_at": None}
            self._write()
            return fid

    def update(self, folder_id: str, name: str | None = None, parent: str | None = None) -> None:
        with self._lock:
            f = self._data.get(folder_id)
            if f is None:
                raise UnknownFolderError(folder_id)
            if parent is not None and parent != f["parent"]:
                self._check_parent(parent, moving=folder_id)
                f["parent"] = parent
            if name is not None:
                f["name"] = name
            f["updated_at"] = time.time()
            self._write()

    def set_trashed(self, folder_id: str, trashed: bool) -> None:
        with self._lock:
            f = self._data.get(folder_id)
            if f is None:
                raise UnknownFolderError(folder_id)
            f["trashed_at"] = time.time() if trashed else None
            if not trashed and f["parent"] and (f["parent"] not in self._data or self.in_trash(f["parent"])):
                f["parent"] = ""  # its old place is gone or still in the trash
            f["updated_at"] = time.time()
            self._write()

    def remove(self, folder_ids: set[str]) -> None:
        with self._lock:
            for fid in folder_ids:
                self._data.pop(fid, None)
            self._write()

    def merge(self, folders: dict[str, dict]) -> int:
        """Add folders from a backup that this PC doesn't have yet."""
        added = 0
        with self._lock:
            for fid, f in folders.items():
                if valid_folder_id(fid) and fid not in self._data and isinstance(f, dict) and isinstance(f.get("name"), str):
                    self._data[fid] = {
                        "name": f["name"],
                        "parent": f.get("parent") if valid_folder_id(f.get("parent")) else "",
                        "created_at": float(f.get("created_at") or 0),
                        "updated_at": float(f.get("updated_at") or 0),
                        "trashed_at": float(f["trashed_at"]) if f.get("trashed_at") else None,
                    }
                    added += 1
            if added:
                self._write()
        return added
