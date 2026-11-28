"""Back up the file list (manifests + thumbnails) to the storage provider.

Without manifests, stored pieces can't be put back together, so every file
stored on a remote provider also gets one encrypted catalog entry in a
separate place (the #shard-index channel on Discord). On a new PC, connecting
the same bot and adding the recovery key brings the whole library back.

Entry format: ``b"SHDX1" + key_id (16 ascii hex) + sealed(json)`` where the
JSON is sealed with that master key (AES-GCM) and holds the file id, the
manifest (which carries the file's folder and trash state), the thumbnail and
the original upload time. The folder table and the album table are one more
entry each, of the same format, with ``"kind": "folders"`` / ``"albums"``, and
so is the activity log (``"kind": "activity"``, see ``activity.py``).

Renaming, moving or trashing a file rewrites its entry. Each entry carries
``saved_at``; if an old entry could not be deleted, restore keeps the newest.
"""

from __future__ import annotations

import base64
import json
import logging
import os
import threading
import time
from dataclasses import dataclass
from pathlib import Path

from cryptography.exceptions import InvalidTag

from app.services.encryption import Keyring, MissingKeyError
from app.services.folders import FolderStore
from app.services.integrity import IntegrityError
from app.services.manifest import Manifest
from app.services.manifest_store import ManifestStore, UnknownFileError
from app.services.thumbnails import ThumbnailCache
from app.storage.base import StorageAdapter, StorageError

log = logging.getLogger("shard.backup")
MAGIC = b"SHDX1"
AAD = b"shard:index:v1"
FOLDERS_KEY = "__folders__"  # refs entry for the folder table
ALBUMS_KEY = "__albums__"  # refs entry for the album table
ACTIVITY_KEY = "__activity__"  # refs entry for the activity log
TABLE_KEYS = {FOLDERS_KEY: "folders", ALBUMS_KEY: "albums", ACTIVITY_KEY: "activity"}


@dataclass
class RestoreReport:
    restored: int = 0
    already_here: int = 0
    no_key: int = 0
    unreadable: int = 0
    folders: int = 0
    albums: int = 0
    activity: int = 0


class CatalogBackup:
    def __init__(
        self,
        adapter: StorageAdapter,
        store: ManifestStore,
        thumbs: ThumbnailCache,
        keyring: Keyring,
        refs_path: Path | str,
        folders: FolderStore | None = None,
        albums=None,
        activity=None,
    ) -> None:
        self.adapter = adapter
        self.store = store
        self.thumbs = thumbs
        self.keyring = keyring
        self.refs_path = Path(refs_path)
        self.dirty_path = self.refs_path.with_name(self.refs_path.stem + ".dirty.json")
        self.folders = folders
        self.albums = albums
        self.activity = activity
        self._lock = threading.Lock()

    # --- local map of file id -> backup ref -----------------------------------

    def _load_refs(self) -> dict[str, str]:
        try:
            return json.loads(self.refs_path.read_text(encoding="utf-8"))
        except (FileNotFoundError, ValueError):
            return {}

    def _save_refs(self, refs: dict[str, str]) -> None:
        tmp = self.refs_path.with_suffix(".tmp")
        tmp.write_text(json.dumps(refs, indent=1), encoding="utf-8")
        os.replace(tmp, self.refs_path)

    def _load_dirty(self) -> set[str]:
        try:
            return set(json.loads(self.dirty_path.read_text(encoding="utf-8")))
        except (FileNotFoundError, ValueError, TypeError):
            return set()

    def _set_dirty(self, key: str, dirty: bool) -> None:
        with self._lock:
            keys = self._load_dirty()
            if (key in keys) == dirty:
                return
            keys.add(key) if dirty else keys.discard(key)
            tmp = self.dirty_path.with_suffix(".tmp")
            tmp.write_text(json.dumps(sorted(keys)), encoding="utf-8")
            os.replace(tmp, self.dirty_path)

    def mark_dirty(self, file_id: str) -> None:
        """The entry for this file is out of date; ``sync`` rewrites it."""
        self._set_dirty(file_id, True)

    def _seal(self, key, payload: dict) -> bytes:
        payload["saved_at"] = time.time()
        return MAGIC + key.key_id.encode() + key.seal(json.dumps(payload).encode(), AAD)

    def _replace_ref(self, key: str, ref: str) -> None:
        with self._lock:
            refs = self._load_refs()
            old = refs.get(key)
            refs[key] = ref
            self._save_refs(refs)
        self._set_dirty(key, False)
        if old and old != ref:
            self._quiet_delete(old)

    # --- operations -----------------------------------------------------------

    @staticmethod
    def needs_backup(manifest: Manifest) -> bool:
        return manifest.provider != "local"

    def backup(self, file_id: str) -> str | None:
        manifest = self.store.load(file_id)
        if not self.needs_backup(manifest):
            return None
        key = self.keyring.get(manifest.key_ref) if manifest.encrypted else self.keyring.primary
        thumb = self.thumbs.path(file_id)
        payload = {
            "v": 1,
            "file_id": file_id,
            "manifest": manifest.to_json(),
            "thumbnail": base64.b64encode(thumb.read_bytes()).decode() if thumb.is_file() else None,
            "created_at": self.store._path(file_id).stat().st_mtime,
        }
        try:
            ref = self.adapter.put(self._seal(key, payload))
        except BaseException:
            self.mark_dirty(file_id)
            raise
        self._replace_ref(file_id, ref)
        return ref

    def _table(self, key: str):
        return {FOLDERS_KEY: self.folders, ALBUMS_KEY: self.albums, ACTIVITY_KEY: self.activity}[key]

    def backup_table(self, key: str) -> str | None:
        """Write a whole table (folders or albums) as one entry, replacing the last one."""
        store = self._table(key)
        if store is None:
            return None
        table = store.export()
        if not table and key not in self._load_refs():
            self._set_dirty(key, False)
            return None
        kind = TABLE_KEYS[key]
        payload = {"v": 1, "kind": kind, kind: table}
        try:
            ref = self.adapter.put(self._seal(self.keyring.primary, payload))
        except BaseException:
            self._set_dirty(key, True)
            raise
        self._replace_ref(key, ref)
        return ref

    def backup_folders(self) -> str | None:
        return self.backup_table(FOLDERS_KEY)

    def backup_albums(self) -> str | None:
        return self.backup_table(ALBUMS_KEY)

    def remove(self, file_id: str) -> None:
        with self._lock:
            refs = self._load_refs()
            ref = refs.pop(file_id, None)
            self._save_refs(refs)
        self._set_dirty(file_id, False)
        if ref:
            self._quiet_delete(ref)

    def _quiet_delete(self, ref: str) -> None:
        try:
            self.adapter.delete(ref)
        except StorageError as exc:
            log.warning("Could not delete old catalog entry: %s", exc)

    def pending(self) -> list[str]:
        refs = self._load_refs()
        dirty = self._load_dirty()
        out = []
        for fid, m in self.store.items():
            if (fid not in refs or fid in dirty) and self.needs_backup(m):
                out.append(fid)
        for key in TABLE_KEYS:
            store = self._table(key)
            if key in dirty or (store is not None and key not in refs and store.export()):
                out.append(key)
        return out

    def status(self) -> dict:
        refs = self._load_refs()
        # the activity log is backed up in batches; it isn't counted as waiting
        pending = [k for k in self.pending() if k != ACTIVITY_KEY]
        return {"backed_up": len([k for k in refs if k not in TABLE_KEYS]), "pending": len(pending)}

    def sync(self) -> int:
        """Back up anything not yet backed up (e.g. after a network failure)."""
        done = 0
        for fid in self.pending():
            try:
                if fid in TABLE_KEYS:
                    self.backup_table(fid)
                else:
                    self.backup(fid)
                done += 1
            except (StorageError, UnknownFileError, MissingKeyError) as exc:
                log.warning("Catalog backup of %s failed: %s", fid, exc)
        return done

    def restore(self) -> RestoreReport:
        """Bring back every catalog entry this PC has a key for."""
        report = RestoreReport()
        refs = self._load_refs()
        newest: dict[str, tuple[float, str, dict]] = {}  # file id -> (saved_at, ref, payload)
        tables: dict[str, list[tuple[float, str, dict]]] = {kind: [] for kind in TABLE_KEYS.values()}
        for ref in self.adapter.list_refs():
            try:
                blob = self.adapter.get(ref)
                if not blob.startswith(MAGIC) or len(blob) < len(MAGIC) + 16:
                    report.unreadable += 1
                    continue
                key_id = blob[len(MAGIC) : len(MAGIC) + 16].decode("ascii", "replace")
                try:
                    key = self.keyring.get(key_id)
                except MissingKeyError:
                    report.no_key += 1
                    continue
                payload = json.loads(key.open(blob[len(MAGIC) + 16 :], AAD))
                saved = float(payload.get("saved_at") or 0)
                if payload.get("kind") in tables:
                    tables[payload["kind"]].append((saved, ref, payload))
                    continue
                file_id = payload["file_id"]
                if file_id in newest and newest[file_id][0] >= saved:
                    continue  # an older copy that could not be deleted
                newest[file_id] = (saved, ref, payload)
            except (StorageError, InvalidTag, ValueError, KeyError, TypeError) as exc:
                log.warning("Skipping catalog entry %s: %s", ref, exc)
                report.unreadable += 1

        for file_id, (_, ref, payload) in newest.items():
            try:
                if self.store.exists(file_id):
                    report.already_here += 1
                    refs.setdefault(file_id, ref)
                    continue
                manifest = Manifest.from_json(payload["manifest"])
                if manifest.encrypted and manifest.file_uid != file_id:
                    report.unreadable += 1
                    continue
                self.store.save(file_id, manifest)
                ts = float(payload.get("created_at") or 0)
                if ts:
                    os.utime(self.store._path(file_id), (ts, ts))
                if payload.get("thumbnail"):
                    self.thumbs.path(file_id).write_bytes(base64.b64decode(payload["thumbnail"]))
                refs[file_id] = ref
                report.restored += 1
            except (IntegrityError, ValueError, KeyError, TypeError) as exc:
                log.warning("Skipping catalog entry for %s: %s", file_id, exc)
                report.unreadable += 1

        for key, kind in TABLE_KEYS.items():
            store = self._table(key)
            if tables[kind] and store is not None:
                _, ref, payload = max(tables[kind], key=lambda t: t[0])
                if kind == "activity":  # every copy this key opens: entries are merged by id
                    setattr(report, kind, sum(store.merge(p.get(kind) or []) for _, _, p in tables[kind]))
                else:
                    setattr(report, kind, store.merge(payload.get(kind) or {}))
                    refs.setdefault(key, ref)
        with self._lock:
            self._save_refs(refs)
        return report
