"""The user's file library: engine + thumbnails + display metadata.

Single-user for the PC test build. Ownership checks arrive with Discord login.
"""

from __future__ import annotations

import dataclasses
import logging
import mimetypes
import os
import re
import shutil
import threading
import time
import unicodedata
from dataclasses import asdict, dataclass
from datetime import datetime, timezone
from pathlib import Path

from app.services.backup import CatalogBackup
from app.services.engine import FileEngine
from app.services.folders import FolderError, FolderStore, UnknownFolderError
from app.services.manifest import Manifest
from app.services.streaming import ChunkCache, RangeReader
from app.services.thumbnails import ThumbnailCache

_BAD_CHARS = re.compile(r'[\x00-\x1f\x7f<>:"/\\|?*]')
MAX_NAME_LEN = 200


log = logging.getLogger("shard.library")


def _iso(ts: float | None) -> str | None:
    return datetime.fromtimestamp(ts, timezone.utc).isoformat() if ts else None


class InsufficientDiskSpaceError(OSError):
    pass


def clean_filename(name: str | None) -> str:
    """Keep only a safe display name: no folders, control or reserved chars."""
    name = unicodedata.normalize("NFC", name or "")
    name = name.replace("\\", "/").rsplit("/", 1)[-1]
    name = _BAD_CHARS.sub("_", name).strip(" .")
    if len(name) > MAX_NAME_LEN:
        stem, dot, ext = name.rpartition(".")
        name = (stem[: MAX_NAME_LEN - len(ext) - 1] + "." + ext) if dot and len(ext) < 16 else name[:MAX_NAME_LEN]
    return name or "file"


def kind_for(mime: str) -> str:
    major = mime.split("/", 1)[0]
    if major in ("image", "video", "audio"):
        return major
    if mime == "application/pdf" or major == "text":
        return "document"
    if mime in (
        "application/zip",
        "application/x-zip-compressed",
        "application/x-7z-compressed",
        "application/x-rar-compressed",
        "application/x-tar",
        "application/gzip",
    ):
        return "archive"
    return "file"


@dataclass(frozen=True)
class FileInfo:
    id: str
    name: str
    size: int
    mime: str
    kind: str
    sha256: str
    chunks: int
    created_at: str
    has_thumbnail: bool
    provider: str
    folder_id: str  # "" = top level
    path: str  # folder names, "Photos/2024"; "" at the top level
    trashed_at: str | None

    def to_dict(self) -> dict:
        return asdict(self)


class Library:
    def __init__(
        self, engine: FileEngine, thumbs: ThumbnailCache, backup: CatalogBackup | None = None
    ) -> None:
        self.engine = engine
        self.thumbs = thumbs
        self.backup = backup
        self.folders = FolderStore(engine.store.root.parent / "folders.json")
        self._meta_lock = threading.RLock()  # rename / move / trash
        self.chunk_cache = ChunkCache()  # pieces recently streamed to the viewer
        from app.services.transfers import TransferManager

        # durable upload/download jobs; per user, next to staging
        self.transfers = TransferManager(self, engine.staging_root.parent / "transfers")
        from app.services.sharing import Sharing

        self.sharing = Sharing(self, engine.store.root.parent)  # share links

    def _backup(self, file_id: str) -> None:
        if self.backup is None:
            return
        try:
            self.backup.backup(file_id)
        except Exception as exc:  # the file itself is stored; sync retries later
            log.warning("File list backup failed for %s: %s", file_id, exc)

    def _backup_folders(self) -> None:
        if self.backup is None:
            return
        try:
            self.backup.backup_folders()
        except Exception as exc:  # retried by sync
            log.warning("Folder list backup failed: %s", exc)

    def _info(self, file_id: str, m: Manifest) -> FileInfo:
        mime = mimetypes.guess_type(m.original_filename)[0] or "application/octet-stream"
        mtime = self.engine.store._path(file_id).stat().st_mtime
        folder = self.folders.resolve(m.folder_id)
        return FileInfo(
            id=file_id,
            name=m.original_filename,
            size=m.size_bytes,
            mime=mime,
            kind=kind_for(mime),
            sha256=m.sha256,
            chunks=len(m.chunks),
            created_at=datetime.fromtimestamp(mtime, timezone.utc).isoformat(),
            has_thumbnail=self.thumbs.has(file_id),
            provider=m.provider,
            folder_id=folder,
            path=self.folders.path_of(folder) if folder else "",
            trashed_at=_iso(m.trashed_at),
        )

    def use_primary_adapter(self, adapter) -> None:
        """Send new uploads to ``adapter``; files on other providers stay readable."""
        self.engine.adapters[adapter.capabilities.name] = adapter
        self.engine.adapter = adapter

    def check_disk_space(self, size: int) -> None:
        """Need room for the chunks plus headroom for staging a restore."""
        free = shutil.disk_usage(self.engine.staging_root).free
        if free < 2 * size + 100_000_000:
            raise InsufficientDiskSpaceError(f"Not enough free disk space for {size} bytes")

    def check_upload_folder(self, folder_id: str) -> str:
        """Uploads may go into any folder that exists and isn't in the trash."""
        if folder_id:
            if not self.folders.exists(folder_id):
                raise UnknownFolderError(folder_id)
            if self.folders.in_trash(folder_id):
                raise FolderError("That folder is in the trash")
        return folder_id

    def add(self, source: Path, name: str, folder_id: str = "") -> FileInfo:
        self.check_upload_folder(folder_id)
        file_id, manifest = self.engine.store_file(source, clean_filename(name))
        if folder_id:
            self._set_meta(file_id, folder_id=folder_id, backup=False)
        self.finish_add(file_id, source)
        return self.get(file_id)

    def finish_add(self, file_id: str, source: Path) -> None:
        """After a file is stored: thumbnail (images) and file-list backup."""
        name = self.engine.store.load(file_id).original_filename
        if (mimetypes.guess_type(name)[0] or "").startswith("image/"):
            self.thumbs.make(file_id, source)
        self._backup(file_id)

    def list(self) -> list[FileInfo]:
        """Every file not in the trash, newest first (the Photos view)."""
        return self.search()

    def _in_trash(self, m: Manifest) -> bool:
        return m.trashed_at is not None or self.folders.in_trash(m.folder_id)

    def search(
        self,
        folder: str | None = None,
        recursive: bool = False,
        q: str = "",
        kinds: set[str] | None = None,
        since: datetime | None = None,
        until: datetime | None = None,
        trash: bool = False,
    ) -> list[FileInfo]:
        """Files, newest first.

        ``folder`` None = everywhere, "" = top level, else that folder (and
        below it with ``recursive``). ``q`` matches every word against the
        name and folder path, ignoring case. ``since``/``until`` (aware
        datetimes, inclusive) bound the upload time. ``trash`` lists what is in the
        trash instead: files trashed on their own, not those inside a trashed
        folder (they come back with the folder)."""
        words = [w for w in unicodedata.normalize("NFC", q).casefold().split() if w]
        scope = None
        if folder is not None and folder != "":
            if not self.folders.exists(folder):
                raise UnknownFolderError(folder)
            scope = self.folders.descendants(folder) if recursive else {folder}
        out = []
        for fid, m in self.engine.list_files():
            if trash:
                if m.trashed_at is None or self.folders.in_trash(m.folder_id):
                    continue
            elif self._in_trash(m):
                continue
            where = self.folders.resolve(m.folder_id)
            if scope is not None and where not in scope:
                continue
            if folder == "" and not recursive and where != "":
                continue
            info = self._info(fid, m)
            if kinds and info.kind not in kinds:
                continue
            if since or until:
                at = datetime.fromisoformat(info.created_at)
                if (since and at < since) or (until and at > until):
                    continue
            if words:
                hay = f"{info.name} {info.path}".casefold()
                if not all(w in hay for w in words):
                    continue
            out.append(info)
        key = (lambda f: f.trashed_at or "") if trash else (lambda f: f.created_at)
        return sorted(out, key=key, reverse=True)

    # --- rename, move, trash ----------------------------------------------------

    def _set_meta(self, file_id: str, backup: bool = True, **changes) -> FileInfo:
        """Rewrite a manifest's name/folder/trash fields, keeping its upload
        time (the manifest file's mtime), then refresh its backup entry."""
        with self._meta_lock:
            path = self.engine.store._path(file_id)
            m = self.engine.store.load(file_id)
            st = path.stat()
            self.engine.store.save(file_id, dataclasses.replace(m, **changes))
            os.utime(path, ns=(st.st_atime_ns, st.st_mtime_ns))
        if backup:
            self._backup(file_id)
        return self.get(file_id)

    def rename(self, file_id: str, name: str) -> FileInfo:
        return self._set_meta(file_id, original_filename=clean_filename(name))

    def move(self, file_id: str, folder_id: str) -> FileInfo:
        self.engine.store.load(file_id)
        return self._set_meta(file_id, folder_id=self.check_upload_folder(folder_id))

    def trash(self, file_id: str) -> FileInfo:
        m = self.engine.store.load(file_id)
        if m.trashed_at is not None:
            return self.get(file_id)
        return self._set_meta(file_id, trashed_at=time.time())

    def restore(self, file_id: str) -> FileInfo:
        """Back to its folder, or the top level if that folder is gone or
        still in the trash."""
        m = self.engine.store.load(file_id)
        folder = m.folder_id
        if folder and (not self.folders.exists(folder) or self.folders.in_trash(folder)):
            folder = ""
        return self._set_meta(file_id, trashed_at=None, folder_id=folder)

    # --- folders ------------------------------------------------------------------

    def folder_list(self) -> list[dict]:
        out = []
        for fid, f in self.folders.export().items():
            out.append({
                "id": fid, "name": f["name"], "parent": self.folders.resolve(f["parent"]),
                "path": self.folders.path_of(fid),
                "created_at": _iso(f["created_at"]), "trashed_at": _iso(f["trashed_at"]),
                "in_trash": self.folders.in_trash(fid),
            })
        return sorted(out, key=lambda f: f["path"].casefold())

    def _folder(self, folder_id: str) -> dict:
        return next(f for f in self.folder_list() if f["id"] == folder_id)

    def create_folder(self, name: str, parent: str = "") -> dict:
        fid = self.folders.create(clean_filename(name), parent)
        self._backup_folders()
        return self._folder(fid)

    def update_folder(self, folder_id: str, name: str | None = None, parent: str | None = None) -> dict:
        self.folders.update(folder_id, clean_filename(name) if name is not None else None, parent)
        self._backup_folders()
        return self._folder(folder_id)

    def trash_folder(self, folder_id: str) -> dict:
        self.folders.set_trashed(folder_id, True)
        self._backup_folders()
        return self._folder(folder_id)

    def restore_folder(self, folder_id: str) -> dict:
        self.folders.set_trashed(folder_id, False)
        self._backup_folders()
        return self._folder(folder_id)

    def delete_folder(self, folder_id: str) -> dict:
        """Delete a folder, everything below it and the files in it, for good."""
        self.folders.get(folder_id)
        gone = self.folders.descendants(folder_id)
        files = [fid for fid, m in self.engine.list_files() if m.folder_id in gone]
        for fid in files:
            self.delete(fid)
        self.folders.remove(gone)
        self._backup_folders()
        return {"files_deleted": len(files), "folders_deleted": len(gone)}

    def empty_trash(self) -> dict:
        """Delete every trashed file and folder (and what is inside them).
        This is the only place, besides delete, that removes stored pieces."""
        doomed_folders = {fid for fid in self.folders.export() if self.folders.in_trash(fid)}
        files = [fid for fid, m in self.engine.list_files() if self._in_trash(m)]
        failed = 0
        for fid in files:
            try:
                self.delete(fid)
            except Exception as exc:  # e.g. Discord unreachable: stays in the trash
                log.warning("Could not delete %s while emptying the trash: %s", fid, exc)
                failed += 1
        if failed:  # keep folders so the leftover files stay in the trash
            still = {m.folder_id for _, m in self.engine.list_files()}
            doomed_folders = {f for f in doomed_folders if not (self.folders.descendants(f) & still)}
        self.folders.remove(doomed_folders)
        if doomed_folders:
            self._backup_folders()
        return {"files_deleted": len(files) - failed, "folders_deleted": len(doomed_folders), "failed": failed}

    def get(self, file_id: str) -> FileInfo:
        return self._info(file_id, self.engine.store.load(file_id))

    def restore_to(self, file_id: str, dest: Path, overwrite: bool = False) -> Path:
        return self.engine.restore_file(file_id, dest, overwrite=overwrite)

    def reader(self, file_id: str) -> RangeReader:
        """Byte-range access for previews (video, audio, PDF) without a full restore."""
        manifest = self.engine.store.load(file_id)
        return RangeReader(
            file_id, manifest, self.engine.adapter_for(manifest), self.chunk_cache,
            retry=self.engine.retry, keyring=self.engine.keyring,
        )

    def set_thumbnail(self, file_id: str, image) -> bool:
        """Store a preview image made by the viewer (a video frame, a PDF's
        first page). It is decoded and re-encoded, never kept as sent."""
        self.engine.store.load(file_id)  # must be a real file
        return self.thumbs.make(file_id, image)

    def delete(self, file_id: str) -> None:
        self.engine.delete_file(file_id)
        self.chunk_cache.forget(file_id)
        self.thumbs.delete(file_id)
        if self.backup is not None:
            try:
                self.backup.remove(file_id)
            except Exception as exc:
                log.warning("Could not remove file list backup for %s: %s", file_id, exc)

    def close(self) -> None:
        """Signing out or switching account: pause transfers (they resume later)."""
        self.transfers.close(timeout=5)
        self.sharing.stop()
        self.chunk_cache.close()

    def startup_cleanup(self) -> dict:
        report = asdict(self.engine.reconcile(keep=self.transfers.held_refs()))
        known = set(self.engine.store.ids())
        stale = self.thumbs.ids() - known
        for fid in stale:
            self.thumbs.delete(fid)
        report["thumbnails_removed"] = len(stale)
        return report
