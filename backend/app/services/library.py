"""The user's file library: engine + thumbnails + display metadata.

Single-user for the PC test build. Ownership checks arrive with Discord login.
"""

from __future__ import annotations

import dataclasses
from contextlib import contextmanager
import json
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

from app.services.albums import AlbumStore, UnknownAlbumError
from app.services.activity import ActivityLog, human_size, quoted
from app.services.backup import ACTIVITY_KEY, ALBUMS_KEY, FOLDERS_KEY, CatalogBackup
from app.services.engine import FileEngine
from app.services.folders import FolderError, FolderStore, UnknownFolderError
from app.services.manifest import Manifest
from app.services.streaming import ChunkCache, RangeReader
from app.services.thumbnails import ThumbnailCache, taken_at

MAX_VERSIONS = 10  # older copies kept per file; the oldest beyond this is deleted
RECENT_LIMIT = 100
ACTIVITY_BACKUP_DELAY = 30.0  # seconds: activity entries are backed up in batches
_BAD_CHARS = re.compile(r'[\x00-\x1f\x7f<>:"/\\|?*]')
MAX_NAME_LEN = 200


log = logging.getLogger("shard.library")


def _iso(ts: float | None) -> str | None:
    return datetime.fromtimestamp(ts, timezone.utc).isoformat() if ts else None


class InsufficientDiskSpaceError(OSError):
    pass


class RecentStore:
    """When each file was last opened (this PC only; not backed up)."""

    def __init__(self, path: Path) -> None:
        self.path = path
        self._lock = threading.Lock()

    def load(self) -> dict[str, float]:
        try:
            raw = json.loads(self.path.read_text(encoding="utf-8"))
            return {k: float(v) for k, v in raw.items() if isinstance(k, str)}
        except (FileNotFoundError, ValueError, TypeError, AttributeError):
            return {}

    def _change(self, fn) -> None:
        """``fn`` edits the dict in place and returns False when nothing changed."""
        with self._lock:
            data = self.load()
            if fn(data) is False:
                return
            if len(data) > 2 * RECENT_LIMIT:  # keep the file small
                data = dict(sorted(data.items(), key=lambda kv: kv[1], reverse=True)[:RECENT_LIMIT])
            self.path.parent.mkdir(parents=True, exist_ok=True)
            tmp = self.path.with_suffix(".tmp")
            tmp.write_text(json.dumps(data), encoding="utf-8")
            os.replace(tmp, self.path)

    def touch(self, file_id: str) -> None:
        self._change(lambda d: d.__setitem__(file_id, time.time()))

    def forget(self, file_id: str) -> None:
        self._change(lambda d: d.pop(file_id, None) is not None)

    def replace(self, old: str, new: str) -> None:
        def fn(d):
            if old not in d:
                return False
            d[new] = max(d.pop(old), d.get(new, 0))
        self._change(fn)

    def prune(self, known: set[str]) -> None:
        def fn(d):
            gone = [k for k in d if k not in known]
            for k in gone:
                del d[k]
            return bool(gone)
        self._change(fn)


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
    starred: bool = False
    versions: int = 0  # older copies kept in version history
    version_of: str = ""  # set on an older copy: the current file's id
    taken_at: str | None = None  # photos: EXIF date taken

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
        self.albums = AlbumStore(engine.store.root.parent / "albums.json")
        self._dhash: dict[str, int | None] = {}  # file id -> thumbnail hash (duplicates)
        self._meta_lock = threading.RLock()  # rename / move / trash
        self._defer = threading.local()  # see deferred_backups
        self.chunk_cache = ChunkCache()  # pieces recently streamed to the viewer
        from app.services.transfers import TransferManager

        # durable upload/download jobs; per user, next to staging
        self.transfers = TransferManager(self, engine.staging_root.parent / "transfers")
        from app.services.sharing import Sharing

        self.sharing = Sharing(self, engine.store.root.parent)  # share links
        self.recents = RecentStore(engine.store.root.parent / "recents.json")
        from app.services.folder_sync import FolderSync

        self.sync = FolderSync(self, engine.store.root.parent)  # folders on this PC backed up automatically
        self.activity = ActivityLog(engine.store.root.parent / "activity", lambda: self.engine.keyring)
        self.activity.on_change = self._activity_changed
        self._activity_timer: threading.Timer | None = None
        from app.peer.service import PeerService

        self.peer = PeerService(self, engine.store.root.parent)  # direct PC-to-PC transfers
        from app.services.rekey import KeyChange

        self.key_change = KeyChange(self)  # Security > Change encryption key

    # --- activity log -------------------------------------------------------------

    def record(self, type_: str, text: str, **details) -> None:
        self.activity.record(type_, text, **details)

    def note_version(self, version: str) -> None:
        """At startup: log an update if SharD's version changed since last time."""
        path = self.activity.root / "version.txt"
        try:
            last = path.read_text(encoding="utf-8").strip()
        except FileNotFoundError:
            last = ""
        if last == version:
            return
        if last:
            self.record("app_updated", f"Updated SharD from {last} to {version}", previous=last, version=version)
        tmp = path.with_suffix(".tmp")
        tmp.write_text(version, encoding="utf-8")
        os.replace(tmp, path)

    def _activity_changed(self) -> None:
        """Back the log up a little later, so a burst of actions is one upload."""
        if self.backup is None:
            return
        self.backup.mark_dirty(ACTIVITY_KEY)
        with self._meta_lock:
            if self._activity_timer is not None:
                return
            t = threading.Timer(ACTIVITY_BACKUP_DELAY, self.flush_activity_backup)
            t.daemon = True
            self._activity_timer = t
        t.start()

    def flush_activity_backup(self) -> None:
        with self._meta_lock:
            self._activity_timer = None
        if self.backup is None:
            return
        try:
            self.backup.backup_table(ACTIVITY_KEY)
        except Exception as exc:  # stays dirty; sync retries later
            log.warning("Activity log backup failed: %s", exc)

    def describe_files(self, file_ids: list[str], folder_ids: list[str] = ()) -> str:
        """``'Trip.jpg'``, ``3 files``, ``'Photos' and 2 files``: for activity text."""
        names = []
        for fid in folder_ids:
            try:
                names.append(quoted(self.folders.get(fid)["name"]))
            except Exception:
                names.append("a folder")
        files = [""] * len(file_ids)
        if len(file_ids) == 1:
            try:
                files[0] = self.engine.store.load(file_ids[0]).original_filename
            except Exception:
                pass
        if len(files) == 1 and not names:
            return quoted(files[0]) if files[0] else "a file"
        parts = names if len(names) <= 1 else [f"{len(names)} folders"]
        if files:
            parts.append(quoted(files[0]) if len(files) == 1 and files[0] else f"{len(files)} files")
        return " and ".join(parts) or "nothing"

    @contextmanager
    def deferred_backups(self):
        """Bulk actions: mark changed file-list entries instead of rewriting
        each one on the spot, then catch up in the background."""
        self._defer.active = True
        try:
            yield
        finally:
            self._defer.active = False
            if self.backup is not None:
                threading.Thread(target=self._sync_backup, daemon=True).start()

    def _sync_backup(self) -> None:
        try:
            self.backup.sync()
        except Exception as exc:
            log.warning("File list backup catch-up failed: %s", exc)

    def _backup(self, file_id: str) -> None:
        if self.backup is None:
            return
        if getattr(self._defer, "active", False):
            self.backup.mark_dirty(file_id)
            return
        try:
            self.backup.backup(file_id)
        except Exception as exc:  # the file itself is stored; sync retries later
            log.warning("File list backup failed for %s: %s", file_id, exc)

    def _backup_folders(self) -> None:
        if self.backup is None:
            return
        if getattr(self._defer, "active", False):
            self.backup.mark_dirty(FOLDERS_KEY)
            return
        try:
            self.backup.backup_folders()
        except Exception as exc:  # retried by sync
            log.warning("Folder list backup failed: %s", exc)

    def _version_counts(self, items=None) -> dict[str, int]:
        counts: dict[str, int] = {}
        for _, m in items if items is not None else self.engine.list_files():
            if m.version_of:
                counts[m.version_of] = counts.get(m.version_of, 0) + 1
        return counts

    def _backup_albums(self) -> None:
        if self.backup is None:
            return
        if getattr(self._defer, "active", False):
            self.backup.mark_dirty(ALBUMS_KEY)
            return
        try:
            self.backup.backup_albums()
        except Exception as exc:  # retried by sync
            log.warning("Album list backup failed: %s", exc)

    def _info(self, file_id: str, m: Manifest, versions: int | None = None) -> FileInfo:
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
            starred=m.starred,
            versions=self._version_counts().get(file_id, 0) if versions is None else versions,
            version_of=m.version_of,
            taken_at=_iso(m.taken_at),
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
        """After a file is stored: thumbnail (images), version history (a file
        of the same name already in that folder becomes an older copy of
        this one) and file-list backup."""
        name = self.engine.store.load(file_id).original_filename
        if (mimetypes.guess_type(name)[0] or "").startswith("image/"):
            self.thumbs.make(file_id, source)
            when = taken_at(source)
            if when:
                self._set_meta(file_id, backup=False, taken_at=when)
        self._backup(file_id)
        try:
            self._supersede(file_id)
        except Exception as exc:  # the upload itself is fine; it just stays a separate file
            log.warning("Could not add %s to version history: %s", file_id, exc)

    def list(self) -> list[FileInfo]:
        """Every file not in the trash, newest first (the Photos view)."""
        return self.search()

    def _in_trash(self, m: Manifest) -> bool:
        return m.trashed_at is not None or self.folders.in_trash(m.folder_id)

    # --- version history ----------------------------------------------------------

    def _supersede(self, file_id: str) -> None:
        with self._meta_lock:
            m = self.engine.store.load(file_id)
            if m.version_of or self._in_trash(m):
                return
            where = self.folders.resolve(m.folder_id)
            name = m.original_filename.casefold()
            same = [
                (self.engine.store._path(fid).stat().st_mtime, fid, o)
                for fid, o in self.engine.list_files()
                if fid != file_id and not o.version_of and not self._in_trash(o)
                and o.original_filename.casefold() == name and self.folders.resolve(o.folder_id) == where
            ]
            if not same:
                return
            _, old_id, old = max(same, key=lambda t: t[0])
            self._make_current(file_id, old_id)
            if old.starred:
                self._set_meta(file_id, starred=True)
            self.on_replaced(old_id, file_id)
        self._prune_versions(file_id)

    def on_replaced(self, old_id: str, new_id: str) -> None:
        """Things that point at a file follow it to its new current copy."""
        self.recents.replace(old_id, new_id)
        if self.albums.replace_file(old_id, new_id):
            self._backup_albums()

    def _make_current(self, new_id: str, old_id: str) -> None:
        """``old_id`` and its older copies become versions of ``new_id``."""
        for fid, o in self.engine.list_files():
            if o.version_of == old_id:
                self._set_meta(fid, version_of=new_id)
        self._set_meta(old_id, version_of=new_id, starred=False)

    def _prune_versions(self, file_id: str) -> None:
        olds = self.versions(file_id)
        for v in olds[MAX_VERSIONS:]:
            try:
                self._delete_one(v.id)
            except Exception as exc:
                log.warning("Could not delete old version %s: %s", v.id, exc)

    def versions(self, file_id: str) -> list[FileInfo]:
        """Older copies of a file, newest first."""
        out = [self._info(fid, m, 0) for fid, m in self.engine.list_files() if m.version_of == file_id]
        return sorted(out, key=lambda f: f.created_at, reverse=True)

    def restore_version(self, version_id: str) -> FileInfo:
        """Make an older copy the current file again; the current one (and
        every other copy) goes into its version history."""
        with self._meta_lock:
            v = self.engine.store.load(version_id)
            if not v.version_of:
                return self.get(version_id)
            cur_id = v.version_of
            cur = self.engine.store.load(cur_id)
            self._set_meta(version_id, version_of="", folder_id=cur.folder_id, trashed_at=cur.trashed_at,
                           starred=cur.starred, original_filename=cur.original_filename)
            self._make_current(version_id, cur_id)
            self._set_meta(cur_id, trashed_at=None)
            self.on_replaced(cur_id, version_id)
        return self.get(version_id)

    def search(
        self,
        folder: str | None = None,
        recursive: bool = False,
        q: str = "",
        kinds: set[str] | None = None,
        since: datetime | None = None,
        until: datetime | None = None,
        trash: bool = False,
        starred: bool = False,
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
        items = self.engine.list_files()
        counts = self._version_counts(items)
        for fid, m in items:
            if m.version_of:  # older copies live in version history
                continue
            if starred and not m.starred:
                continue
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
            info = self._info(fid, m, counts.get(fid, 0))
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

    def set_starred(self, file_id: str, starred: bool) -> FileInfo:
        m = self.engine.store.load(file_id)
        if m.version_of:
            raise ValueError("An older version can't be starred")
        if m.starred == starred:
            return self.get(file_id)
        return self._set_meta(file_id, starred=starred)

    def mark_opened(self, file_id: str) -> None:
        self.engine.store.load(file_id)
        self.recents.touch(file_id)

    def recent(self, limit: int = RECENT_LIMIT) -> list[dict]:
        """Files opened or uploaded lately, most recent first, each with
        ``recent_at`` and why (``opened`` / ``uploaded``)."""
        opened = self.recents.load()
        out = []
        for info in self.search():
            up = datetime.fromisoformat(info.created_at).timestamp()
            at = opened.get(info.id, 0)
            d = info.to_dict()
            d["recent_at"] = _iso(max(at, up))
            d["recent_reason"] = "opened" if at > up else "uploaded"
            out.append(d)
        out.sort(key=lambda d: d["recent_at"], reverse=True)
        return out[:limit]

    def usage(self) -> dict:
        """How much is stored: by type, by place (provider / Discord channel)
        and by state (files, older versions, trash)."""
        items = self.engine.list_files()
        by_kind: dict[str, int] = {}
        places: dict[str, dict] = {}
        totals = {"files": 0, "versions": 0, "trash": 0}
        for _, m in items:
            if m.version_of:
                totals["versions"] += m.size_bytes
            elif self._in_trash(m):
                totals["trash"] += m.size_bytes
            else:
                totals["files"] += m.size_bytes
                k = kind_for(mimetypes.guess_type(m.original_filename)[0] or "application/octet-stream")
                by_kind[k] = by_kind.get(k, 0) + m.size_bytes
            # Discord refs are "<channel id>:<message id>": one place per channel (server)
            channel = m.chunks[0].storage_ref.split(":", 1)[0] if m.provider == "discord" and m.chunks else ""
            p = places.setdefault(f"{m.provider}:{channel}",
                                  {"provider": m.provider, "channel_id": channel, "bytes": 0, "files": 0})
            p["bytes"] += m.size_bytes
            p["files"] += 1
        disk = shutil.disk_usage(self.engine.staging_root)
        return {
            "total": sum(totals.values()), **totals, "by_kind": by_kind,
            "places": sorted(places.values(), key=lambda p: -p["bytes"]),
            "disk": {"total": disk.total, "free": disk.free},
            "file_count": sum(1 for _, m in items if not m.version_of),
        }

    # --- albums -------------------------------------------------------------------

    def _album_dict(self, album_id: str, a: dict, live: dict[str, Manifest]) -> dict:
        files = [f for f in a["files"] if f in live]
        cover = next((f for f in reversed(files) if self.thumbs.has(f)), None)
        return {"id": album_id, "name": a["name"], "count": len(files), "cover": cover,
                "created_at": _iso(a["created_at"]), "updated_at": _iso(a["updated_at"])}

    def _live(self) -> dict[str, Manifest]:
        return {fid: m for fid, m in self.engine.list_files() if not m.version_of and not self._in_trash(m)}

    def album_list(self) -> list[dict]:
        live = self._live()
        out = [self._album_dict(aid, a, live) for aid, a in self.albums.export().items()]
        return sorted(out, key=lambda a: a["updated_at"] or "", reverse=True)

    def album(self, album_id: str) -> dict:
        """The album and its files (not those in the trash), in the order added."""
        a = self.albums.get(album_id)
        live = self._live()
        out = self._album_dict(album_id, a, live)
        counts = self._version_counts()
        out["files"] = [self._info(f, live[f], counts.get(f, 0)).to_dict() for f in a["files"] if f in live]
        return out

    def _check_files(self, files: list[str]) -> list[str]:
        for f in files:
            m = self.engine.store.load(f)
            if m.version_of:
                raise ValueError("An older version can't go in an album")
        return files

    def create_album(self, name: str, files: list[str] = ()) -> dict:
        aid = self.albums.create(clean_filename(name), self._check_files(list(files)))
        self._backup_albums()
        return self.album(aid)

    def rename_album(self, album_id: str, name: str) -> dict:
        self.albums.rename(album_id, clean_filename(name))
        self._backup_albums()
        return self.album(album_id)

    def delete_album(self, album_id: str) -> None:
        """The album only; its photos stay where they are."""
        self.albums.delete(album_id)
        self._backup_albums()

    def album_files(self, album_id: str, add: list[str] = (), remove: list[str] = ()) -> dict:
        if add:
            self.albums.add(album_id, self._check_files(list(add)))
        if remove:
            self.albums.remove(album_id, list(remove))
        self._backup_albums()
        return self.album(album_id)

    # --- duplicates ------------------------------------------------------------------

    def duplicates(self, kinds: set[str] | None = None) -> list[dict]:
        """Groups of files that are the same: identical bytes (same SHA-256),
        or for pictures the same image resized or re-saved (equal thumbnail
        hash). Newest first in each group; groups with the most copies first."""
        files = [f for f in self.search() if not kinds or f.kind in kinds]
        groups: list[dict] = []
        seen: set[str] = set()
        by_sha: dict[str, list[FileInfo]] = {}
        for f in files:
            by_sha.setdefault(f.sha256, []).append(f)
        for same in by_sha.values():
            if len(same) > 1:
                groups.append({"reason": "identical", "files": same})
                seen.update(f.id for f in same)
        by_hash: dict[int, list[FileInfo]] = {}
        for f in files:
            if f.kind != "image" or not f.has_thumbnail or f.id in seen:
                continue
            if f.id not in self._dhash:
                self._dhash[f.id] = self.thumbs.dhash(f.id)
            h = self._dhash[f.id]
            if h and h != (1 << 64) - 1:  # flat images (all one colour) say nothing
                by_hash.setdefault(h, []).append(f)
        for same in by_hash.values():
            if len(same) > 1:
                groups.append({"reason": "similar", "files": same})
        groups.sort(key=lambda g: (-len(g["files"]), g["files"][0].created_at), reverse=False)
        return [{"reason": g["reason"], "files": [f.to_dict() for f in g["files"]]} for g in groups]

    OPEN_EXTERNALLY = ("video", "audio", "image")  # never documents or programs: those could run code

    def copy_for_player(self, file_id: str, folder: Path, max_age: float = 86_400) -> Path:
        """A verified, decrypted copy of a video, song or picture in ``folder``
        for another app (the PC's default player) to open, for formats the
        viewer can't play (MKV, AVI, HEVC...). Copies older than ``max_age``
        seconds are deleted first."""
        info = self.get(file_id)
        if info.kind not in self.OPEN_EXTERNALLY:
            raise ValueError("Only videos, music and pictures can be opened in another app")
        folder = Path(folder)
        folder.mkdir(parents=True, exist_ok=True)
        now = time.time()
        for old in folder.iterdir():
            try:
                if old.is_file() and now - old.stat().st_mtime > max_age:
                    old.unlink()
            except OSError:  # still open in the player
                pass
        dest = folder / f"{file_id[:8]} {info.name}"
        if not dest.is_file() or dest.stat().st_size != info.size:
            self.restore_to(file_id, dest, overwrite=True)
        os.utime(dest)
        return dest

    def zip_items(self, file_ids: list[str], folder_ids: list[str]) -> list[tuple[str, str]]:
        """(file id, path inside the zip) for these files and everything in
        these folders (not what is in the trash). Names are made unique."""
        out: list[tuple[str, str]] = []
        taken: set[str] = set()

        def add(fid: str, arc: str) -> None:
            stem, dot, ext = arc.rpartition(".")
            if not dot or "/" in ext:
                stem, ext = arc, ""
            n, candidate = 1, arc
            while candidate.casefold() in taken:
                n += 1
                candidate = f"{stem} ({n}).{ext}" if ext else f"{stem} ({n})"
            taken.add(candidate.casefold())
            out.append((fid, candidate))

        for fid in file_ids:
            m = self.engine.store.load(fid)
            add(fid, m.original_filename)
        live = [(fid, m) for fid, m in self.engine.list_files() if not m.version_of and not self._in_trash(m)]
        for folder_id in folder_ids:
            top = self.folders.get(folder_id)["name"]
            base = self.folders.path_of(folder_id)
            inside = self.folders.descendants(folder_id)
            for fid, m in live:
                where = self.folders.resolve(m.folder_id)
                if where in inside:
                    rel = self.folders.path_of(where)[len(base):].lstrip("/")
                    add(fid, "/".join(p for p in (top, rel, m.original_filename) if p))
        return out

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
        files = [fid for fid, m in self.engine.list_files() if m.folder_id in gone and not m.version_of]
        for fid in files:
            self.delete(fid)
        self.folders.remove(gone)
        self._backup_folders()
        return {"files_deleted": len(files), "folders_deleted": len(gone)}

    def empty_trash(self) -> dict:
        """Delete every trashed file and folder (and what is inside them).
        This is the only place, besides delete, that removes stored pieces."""
        doomed_folders = {fid for fid in self.folders.export() if self.folders.in_trash(fid)}
        files = [fid for fid, m in self.engine.list_files() if self._in_trash(m) and not m.version_of]
        failed = 0
        for fid in files:
            try:
                self.delete(fid)
            except Exception as exc:  # e.g. Discord unreachable: stays in the trash
                log.warning("Could not delete %s while emptying the trash: %s", fid, exc)
                failed += 1
        if failed:  # keep folders so the leftover files stay in the trash
            still = {m.folder_id for _, m in self.engine.list_files() if not m.version_of}
            doomed_folders = {f for f in doomed_folders if not (self.folders.descendants(f) & still)}
        self.folders.remove(doomed_folders)
        if doomed_folders:
            self._backup_folders()
        return {"files_deleted": len(files) - failed, "folders_deleted": len(doomed_folders), "failed": failed}

    def get(self, file_id: str) -> FileInfo:
        return self._info(file_id, self.engine.store.load(file_id))

    def restore_to(self, file_id: str, dest: Path, overwrite: bool = False) -> Path:
        return self.engine.restore_file(file_id, dest, overwrite=overwrite, peer=self.peer.own_source)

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
        """Delete for good. Deleting a current file deletes its older copies too."""
        for fid, m in self.engine.list_files():
            if m.version_of == file_id:
                self._delete_one(fid)
        self._delete_one(file_id)

    def _delete_one(self, file_id: str) -> None:
        self.engine.delete_file(file_id)
        self.recents.forget(file_id)
        self._dhash.pop(file_id, None)
        if self.albums.forget_files({file_id}):
            self._backup_albums()
        self.chunk_cache.forget(file_id)
        self.thumbs.delete(file_id)
        if self.backup is not None:
            try:
                self.backup.remove(file_id)
            except Exception as exc:
                log.warning("Could not remove file list backup for %s: %s", file_id, exc)

    def close(self) -> None:
        """Signing out or switching account: pause transfers (they resume later)."""
        self.sync.stop()
        self.key_change.stop()
        with self._meta_lock:
            timer, self._activity_timer = self._activity_timer, None
        if timer is not None:
            timer.cancel()  # still marked dirty: backed up on next open
        self.transfers.close(timeout=5)
        self.sharing.stop()
        self.peer.stop()
        self.chunk_cache.close()

    def startup_cleanup(self) -> dict:
        self.recents.prune(set(self.engine.store.ids()))
        report = asdict(self.engine.reconcile(keep=self.transfers.held_refs()))
        known = set(self.engine.store.ids())
        stale = self.thumbs.ids() - known
        for fid in stale:
            self.thumbs.delete(fid)
        report["thumbnails_removed"] = len(stale)
        return report
