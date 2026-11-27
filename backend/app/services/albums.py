"""Photo albums: a small per-user table of {id: name, files, times}.

An album only points at files (a photo can be in many albums, and removing it
from an album doesn't touch the file). Like the folder table it is one JSON
file next to the manifests and one encrypted entry in #shard-index.
"""

from __future__ import annotations

import json
import os
import threading
import time
import uuid
from pathlib import Path

from app.services.folders import valid_folder_id

MAX_ALBUMS = 1000
MAX_ALBUM_FILES = 20000


class UnknownAlbumError(KeyError):
    pass


def _clean(a: object) -> dict | None:
    if not isinstance(a, dict) or not isinstance(a.get("name"), str):
        return None
    files = [f for f in (a.get("files") or []) if valid_folder_id(f)]
    return {
        "name": a["name"][:200],
        "files": list(dict.fromkeys(files))[:MAX_ALBUM_FILES],
        "created_at": float(a.get("created_at") or 0),
        "updated_at": float(a.get("updated_at") or 0),
    }


class AlbumStore:
    def __init__(self, path: Path | str) -> None:
        self.path = Path(path)
        self._lock = threading.RLock()
        self._data: dict[str, dict] = self._read()

    def _read(self) -> dict[str, dict]:
        try:
            raw = json.loads(self.path.read_text(encoding="utf-8"))
        except (FileNotFoundError, ValueError):
            return {}
        out = {}
        for aid, a in (raw.get("albums") or {}).items():
            clean = _clean(a)
            if valid_folder_id(aid) and clean:
                out[aid] = clean
        return out

    def _write(self) -> None:
        self.path.parent.mkdir(parents=True, exist_ok=True)
        tmp = self.path.with_suffix(".tmp")
        tmp.write_text(json.dumps({"v": 1, "albums": self._data}), encoding="utf-8")
        os.replace(tmp, self.path)

    def export(self) -> dict[str, dict]:
        with self._lock:
            return {k: {**v, "files": list(v["files"])} for k, v in self._data.items()}

    def get(self, album_id: str) -> dict:
        with self._lock:
            try:
                a = self._data[album_id]
            except KeyError:
                raise UnknownAlbumError(album_id) from None
            return {**a, "files": list(a["files"])}

    def create(self, name: str, files: list[str] = ()) -> str:
        with self._lock:
            if len(self._data) >= MAX_ALBUMS:
                raise ValueError("Too many albums")
            aid = uuid.uuid4().hex
            now = time.time()
            self._data[aid] = {"name": name, "files": [], "created_at": now, "updated_at": now}
            self._add(aid, files)
            self._write()
            return aid

    def rename(self, album_id: str, name: str) -> None:
        with self._lock:
            self.get(album_id)
            self._data[album_id]["name"] = name
            self._data[album_id]["updated_at"] = time.time()
            self._write()

    def delete(self, album_id: str) -> None:
        with self._lock:
            self.get(album_id)
            del self._data[album_id]
            self._write()

    def _add(self, album_id: str, files) -> int:
        a = self._data[album_id]
        have = set(a["files"])
        new = [f for f in dict.fromkeys(files) if valid_folder_id(f) and f not in have]
        if len(a["files"]) + len(new) > MAX_ALBUM_FILES:
            raise ValueError("That album is full")
        a["files"].extend(new)
        a["updated_at"] = time.time()
        return len(new)

    def add(self, album_id: str, files: list[str]) -> int:
        with self._lock:
            self.get(album_id)
            n = self._add(album_id, files)
            self._write()
            return n

    def remove(self, album_id: str, files: list[str]) -> int:
        with self._lock:
            self.get(album_id)
            a = self._data[album_id]
            drop = set(files)
            before = len(a["files"])
            a["files"] = [f for f in a["files"] if f not in drop]
            a["updated_at"] = time.time()
            self._write()
            return before - len(a["files"])

    def replace_file(self, old: str, new: str) -> bool:
        """A file got a new current copy (version history): albums follow it."""
        with self._lock:
            changed = False
            for a in self._data.values():
                if old in a["files"]:
                    a["files"] = [new if f == old else f for f in a["files"]]
                    a["files"] = list(dict.fromkeys(a["files"]))
                    changed = True
            if changed:
                self._write()
            return changed

    def forget_files(self, gone: set[str]) -> bool:
        """Files deleted for good leave every album."""
        with self._lock:
            changed = False
            for a in self._data.values():
                keep = [f for f in a["files"] if f not in gone]
                if len(keep) != len(a["files"]):
                    a["files"] = keep
                    changed = True
            if changed:
                self._write()
            return changed

    def merge(self, albums: dict[str, dict]) -> int:
        """Add albums from a backup that this PC doesn't have yet."""
        added = 0
        with self._lock:
            for aid, a in (albums or {}).items():
                clean = _clean(a)
                if valid_folder_id(aid) and aid not in self._data and clean:
                    self._data[aid] = clean
                    added += 1
            if added:
                self._write()
        return added
