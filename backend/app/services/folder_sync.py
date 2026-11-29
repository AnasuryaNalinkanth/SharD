"""Folder sync: keep a copy of chosen folders on this PC backed up in SharD,
like a desktop sync client, one way (PC to SharD).

- Each synced folder gets a SharD folder of the same name at the top of
  Drive; subfolders are mirrored as SharD folders.
- A scan walks the folder and compares every file's size and modification time with what was synced
  last time (``sync.json`` holds the index, so a scan after the app was
  closed catches up on everything that changed meanwhile).
- New file: uploaded. Changed file: uploaded again, and the old copy goes
  into the file's version history. Deleted file: its SharD copy is moved to
  the trash (restorable), never deleted for good.
- Uploads are normal durable transfer jobs (resume, retry, cancel; one at a
  time). A file still being written (changed in the last few seconds) waits
  for the next scan.
- A file watcher (``watchdog``, ReadDirectoryChangesW on Windows) notices
  changes as they happen and scans that folder once it has been quiet for
  ``DEBOUNCE`` seconds (at most ``MAX_DELAY`` after the first change, so a
  folder that never stops changing still syncs). A full scan of every folder
  still runs on start and as a fallback (a drive plugged back in, anything
  the watcher missed): every ``interval`` seconds while some folder can't be
  watched (some network drives), every ``watched_interval`` (15 minutes) while
  the watcher covers them all, so an idle SharD doesn't walk big folders
  every minute. Each folder
  can be paused, all of sync can be paused at once, and **Sync now** scans
  at once.

Renaming or moving a file on the PC shows up as a delete plus a new file, so
it is uploaded again. Changes made in SharD are not copied back to the PC.
"""

from __future__ import annotations

import json
import logging
import os
import shutil
import threading
import time
import uuid
from pathlib import Path
from typing import TYPE_CHECKING

from app.services.folders import FolderError, UnknownFolderError
from app.services.manifest_store import UnknownFileError

if TYPE_CHECKING:
    from app.services.library import Library

log = logging.getLogger("shard.sync")

SETTLE_SECONDS = 5  # a file changed more recently than this is probably still being written
SCAN_INTERVAL = 60.0  # fallback full scan while some folder can't be watched
WATCHED_SCAN_INTERVAL = 900.0  # ... and while the watcher covers every folder
DEBOUNCE = SETTLE_SECONDS + 1.0  # quiet time after a change before scanning (lets the file settle)
MAX_DELAY = 30.0  # scan a busy folder at least this soon after its first change
MAX_EVENTS = 60
SKIP_NAMES = {"desktop.ini", "thumbs.db", ".ds_store"}
SKIP_PREFIXES = ("~$", ".~", "~lock.")
SKIP_SUFFIXES = (".tmp", ".part", ".crdownload", ".partial", ".download", ".swp")


class SyncError(ValueError):
    """Something the user can fix (shown as a 400)."""


def _skip(name: str) -> bool:
    low = name.lower()
    return low in SKIP_NAMES or low.startswith(SKIP_PREFIXES) or low.endswith(SKIP_SUFFIXES)


class FolderSync:
    def __init__(self, library: "Library", root: Path | str, interval: float = SCAN_INTERVAL) -> None:
        self.library = library
        self.path = Path(root) / "sync.json"
        self.interval = interval
        self.watched_interval = WATCHED_SCAN_INTERVAL
        self.now = time.time
        self._lock = threading.RLock()
        self._scan_lock = threading.Lock()
        self._stop = threading.Event()
        self._wake = threading.Event()
        self._thread: threading.Thread | None = None
        self._full_now = True  # next loop pass scans every folder
        self._dirty: dict[str, tuple[float, float]] = {}  # sid -> (first, last) change the watcher saw
        self._observer = None  # watchdog Observer, made in start()
        self._watches: dict[str, tuple[str, object]] = {}  # sid -> (path, ObservedWatch)
        self._data = self._read()

    # --- persistence ------------------------------------------------------------

    def _read(self) -> dict:
        try:
            data = json.loads(self.path.read_text(encoding="utf-8"))
            if isinstance(data.get("folders"), dict):
                return data
        except (FileNotFoundError, ValueError, AttributeError):
            pass
        return {"v": 1, "folders": {}}

    def _write(self) -> None:
        self.path.parent.mkdir(parents=True, exist_ok=True)
        tmp = self.path.with_suffix(".tmp")
        tmp.write_text(json.dumps(self._data), encoding="utf-8")
        os.replace(tmp, self.path)

    def _event(self, f: dict, what: str, name: str) -> None:
        f.setdefault("events", []).insert(0, {"at": self.now(), "what": what, "name": name})
        del f["events"][MAX_EVENTS:]

    # --- public -------------------------------------------------------------------

    def _public(self, sid: str, f: dict) -> dict:
        jobs = {j["id"]: j for j in self.library.transfers.list()}
        pending = sum(1 for e in f["index"].values()
                      if e.get("job") in jobs and jobs[e["job"]]["state"] in ("queued", "running", "retrying"))
        return {
            "id": sid, "path": f["path"], "name": Path(f["path"]).name or f["path"], "folder_id": f["folder_id"],
            "paused": f["paused"], "files": len(f["index"]), "pending": pending,
            "last_scan_at": f.get("last_scan_at"), "error": f.get("error"),
            "events": f.get("events", [])[:20],
        }

    @property
    def paused_all(self) -> bool:
        return bool(self._data.get("paused_all"))

    def _record(self, type_: str, text: str, **details) -> None:
        record = getattr(self.library, "record", None)
        if callable(record):
            record(type_, text, **details)

    def set_paused_all(self, paused: bool) -> None:
        """Pause or resume every synced folder at once (the tray's Pause sync)."""
        with self._lock:
            changed = bool(self._data.get("paused_all")) != bool(paused)
            self._data["paused_all"] = bool(paused)
            self._write()
        if changed:
            self._record("sync_paused" if paused else "sync_resumed",
                         "Paused folder sync" if paused else "Resumed folder sync")
        if not paused:
            self.kick()
        else:
            self._wake.set()  # the loop drops its watchers

    def list(self) -> list[dict]:
        with self._lock:
            return [self._public(s, f) for s, f in sorted(self._data["folders"].items(), key=lambda kv: kv[1]["path"].lower())]

    def get(self, sid: str) -> dict:
        with self._lock:
            return self._public(sid, self._folder(sid))

    def local_copies(self) -> dict[str, tuple[str, int, int]]:
        """``file id -> (path on this PC, size, mtime_ns)`` as last synced,
        for direct transfers (a file changed since then no longer matches)."""
        out: dict[str, tuple[str, int, int]] = {}
        with self._lock:
            for f in self._data["folders"].values():
                root = Path(f["path"])
                for rel, e in f["index"].items():
                    fid = e.get("file_id")
                    if fid:
                        out[fid] = (str(root.joinpath(*rel.split("/"))), e.get("size"), e.get("mtime"))
        return out

    def _folder(self, sid: str) -> dict:
        try:
            return self._data["folders"][sid]
        except KeyError:
            raise KeyError(sid) from None

    def add(self, local: str) -> dict:
        """Start syncing a folder on this PC; scans it right away (in the background)."""
        p = Path(os.path.expandvars(os.path.expanduser((local or "").strip().strip('"'))))
        if not p.is_absolute() or not p.is_dir():
            raise SyncError("Choose a folder that exists on this PC")
        p = p.resolve()
        data_root = self.path.parent.resolve()
        if p == data_root or data_root in p.parents or p in data_root.parents:
            raise SyncError("That folder holds SharD's own data and can't be synced")
        with self._lock:
            for f in self._data["folders"].values():
                other = Path(f["path"])
                if p == other or other in p.parents or p in other.parents:
                    raise SyncError(f"That overlaps a folder already being synced ({other})")
            name = p.name or str(p).replace(":", "").strip("\\/") or "Folder"
            folder_id = self.library.create_folder(f"{name}", "")["id"]
            sid = uuid.uuid4().hex
            self._data["folders"][sid] = {"path": str(p), "folder_id": folder_id, "paused": False,
                                          "index": {}, "dirs": {"": folder_id}, "events": []}
            self._write()
        self._record("sync_started", f"Started syncing the folder {p} on this PC", sync_id=sid)
        self.kick()
        return self.get(sid)

    def set_paused(self, sid: str, paused: bool) -> dict:
        with self._lock:
            f = self._folder(sid)
            changed = bool(f["paused"]) != bool(paused)
            f["paused"] = bool(paused)
            self._write()
        if changed:
            self._record("sync_paused" if paused else "sync_resumed",
                         f"{'Paused' if paused else 'Resumed'} syncing {f['path']}", sync_id=sid)
        if not paused:
            self.kick()
        else:
            self._wake.set()  # the loop drops its watcher
        return self.get(sid)

    def remove(self, sid: str) -> None:
        """Stop syncing. What is already in SharD stays there."""
        with self._lock:
            path = self._folder(sid)["path"]
            del self._data["folders"][sid]
            self._dirty.pop(sid, None)
            self._write()
        self._record("sync_stopped", f"Stopped syncing {path} (files already in SharD stay)", sync_id=sid)
        self._wake.set()  # the loop drops its watcher

    # --- background loop ------------------------------------------------------------

    def start(self) -> None:
        if self._thread and self._thread.is_alive():
            return
        self._stop.clear()
        self._start_watcher()
        self._thread = threading.Thread(target=self._loop, name="shard-sync", daemon=True)
        self._thread.start()

    def stop(self) -> None:
        self._stop.set()
        self._wake.set()
        obs, self._observer = self._observer, None
        self._watches.clear()
        if obs is not None:
            try:
                obs.stop()
            except Exception:
                pass

    def kick(self) -> None:
        """Scan every folder soon (Sync now, a folder added or resumed)."""
        self._full_now = True
        self._wake.set()

    def changed(self, sid: str, at: float | None = None) -> None:
        """The watcher saw something change in this folder: scan it once it goes quiet."""
        t = time.monotonic() if at is None else at
        with self._lock:
            first = self._dirty.get(sid, (t, t))[0]
            self._dirty[sid] = (first, t)
        self._wake.set()

    def due(self, now: float) -> tuple[list[str], float | None]:
        """Take the folders whose changes have settled; also say when the next one will."""
        with self._lock:
            ready = [s for s, (first, last) in self._dirty.items()
                     if now - last >= DEBOUNCE or now - first >= MAX_DELAY]
            for s in ready:
                del self._dirty[s]
            later = [min(last + DEBOUNCE, first + MAX_DELAY) for first, last in self._dirty.values()]
        return ready, (min(later) if later else None)

    def _loop(self) -> None:
        next_full = last_full = 0.0
        while not self._stop.is_set():
            try:
                if self._full_now or time.monotonic() >= next_full:
                    self._full_now = False
                    with self._lock:
                        self._dirty.clear()
                    last_full = time.monotonic()
                    self.scan_all()
                else:
                    for sid in self.due(time.monotonic())[0]:
                        with self._lock:
                            f = self._data["folders"].get(sid)
                            skip = f is None or f["paused"] or self.paused_all
                        if not skip and not self._stop.is_set():
                            self.scan(sid)
                self._refresh_watches()
            except Exception:  # never let the loop die
                log.exception("Folder sync scan failed")
            # a folder the watcher lost (drive unplugged) brings the next full scan closer
            next_full = last_full + self._full_scan_every()
            soon = self.due(float("-inf"))[1]  # peek only: nothing is due at -inf
            wake_at = next_full if soon is None else min(next_full, soon)
            self._wake.wait(max(0.05, wake_at - time.monotonic()))
            self._wake.clear()

    def _full_scan_every(self) -> float:
        """Seconds to the next fallback scan: rarely while every active folder is watched."""
        with self._lock:
            active = [] if self.paused_all else [s for s, f in self._data["folders"].items() if not f["paused"]]
        if self._observer is not None and all(s in self._watches for s in active):
            return max(self.interval, self.watched_interval)
        return self.interval

    # --- file watcher ----------------------------------------------------------------

    def _start_watcher(self) -> None:
        try:
            from watchdog.observers import Observer
        except ImportError:  # no watcher: periodic scans only
            log.warning("watchdog is not installed; folder sync rescans every %ss", self.interval)
            return
        self._observer = Observer()
        self._observer.daemon = True
        self._observer.start()

    def _refresh_watches(self) -> None:
        """Watch every synced, unpaused folder that exists; drop the rest."""
        obs = self._observer
        if obs is None:
            return
        with self._lock:
            want = {} if self.paused_all else {
                s: f["path"] for s, f in self._data["folders"].items() if not f["paused"]}
        for sid, (path, watch) in list(self._watches.items()):
            if want.get(sid) != path or not os.path.isdir(path):
                del self._watches[sid]
                try:
                    obs.unschedule(watch)
                except Exception:
                    pass
        for sid, path in want.items():
            if sid in self._watches or not os.path.isdir(path):
                continue
            try:
                watch = obs.schedule(_Handler(self, sid), path, recursive=True)
            except Exception as exc:  # the periodic scan still covers this folder
                log.warning("Can't watch %s for changes: %s", path, exc)
                continue
            self._watches[sid] = (path, watch)

    def scan_all(self) -> dict:
        totals = {"uploaded": 0, "trashed": 0}
        if self.paused_all:
            return totals
        with self._lock:
            ids = [s for s, f in self._data["folders"].items() if not f["paused"]]
        for sid in ids:
            if self._stop.is_set():
                break
            r = self.scan(sid)
            totals["uploaded"] += r["uploaded"]
            totals["trashed"] += r["trashed"]
        return totals

    # --- one scan ----------------------------------------------------------------------

    def _dir_folder(self, f: dict, rel_dir: str) -> str:
        """The SharD folder for a subfolder of the synced folder (made if needed)."""
        dirs = f["dirs"]
        fid = dirs.get(rel_dir)
        lib = self.library
        if fid and lib.folders.exists(fid) and not lib.folders.in_trash(fid):
            return fid
        parent_rel, _, name = rel_dir.rpartition("/")
        parent = self._dir_folder(f, parent_rel) if rel_dir else ""
        if not rel_dir:
            raise SyncError("The SharD folder for this sync was deleted or is in the trash. "
                            "Restore it, or remove this folder from sync and add it again.")
        existing = next((x["id"] for x in lib.folder_list()
                         if x["parent"] == parent and x["name"] == name and not x["in_trash"]), None)
        dirs[rel_dir] = existing or lib.create_folder(name, parent)["id"]
        return dirs[rel_dir]

    def _walk(self, root: Path) -> dict[str, tuple[int, int, Path]]:
        out: dict[str, tuple[int, int, Path]] = {}
        stack = [(root, "")]
        while stack:
            d, rel = stack.pop()
            try:
                entries = list(os.scandir(d))
            except OSError as exc:
                if rel == "":
                    raise
                log.warning("Can't read %s: %s", d, exc)
                continue
            for e in entries:
                if _skip(e.name) or e.is_symlink():
                    continue
                r = f"{rel}/{e.name}" if rel else e.name
                try:
                    if e.is_dir(follow_symlinks=False):
                        stack.append((Path(e.path), r))
                    elif e.is_file(follow_symlinks=False):
                        st = e.stat(follow_symlinks=False)
                        out[r] = (st.st_size, st.st_mtime_ns, Path(e.path))
                except OSError:
                    continue
        return out

    def _alive(self, file_id: str | None) -> bool:
        if not file_id:
            return False
        try:
            m = self.library.engine.store.load(file_id)
        except (UnknownFileError, ValueError):
            return False
        return not m.version_of and m.trashed_at is None

    def scan(self, sid: str) -> dict:
        """Compare the folder with what was synced and queue the differences."""
        report = {"uploaded": 0, "trashed": 0}
        with self._scan_lock:
            with self._lock:
                f = self._folder(sid)
                root = Path(f["path"])
            try:
                seen = self._walk(root)
            except OSError:
                with self._lock:
                    f["error"] = "The folder can't be found on this PC (unplugged drive, renamed or deleted?)"
                    f["last_scan_at"] = self.now()
                    self._write()
                return report
            jobs = {j["id"]: j for j in self.library.transfers.list()}
            settle = (self.now() - SETTLE_SECONDS) * 1e9
            lib = self.library
            with self._lock:  # work on a copy; copying big files must not block the app
                index = json.loads(json.dumps(f["index"]))
                dirs = dict(f["dirs"])
            work = {"dirs": dirs}
            events: list[tuple[str, str]] = []
            error = None
            try:
                for rel, (size, mtime, path) in sorted(seen.items()):
                    old = index.get(rel)
                    job = jobs.get(old.get("job")) if old else None
                    if job and job["state"] in ("queued", "running", "retrying"):
                        continue  # still uploading the last change
                    if old and old["size"] == size and old["mtime"] == mtime:
                        continue  # unchanged (a failed upload is retried from Transfers)
                    if mtime > settle:
                        continue  # still being written; next scan
                    folder_id = self._dir_folder(work, rel.rpartition("/")[0])
                    lib.check_disk_space(size)
                    job_id, tmp = lib.transfers.new_upload_path()
                    try:
                        shutil.copyfile(path, tmp)
                    except OSError as exc:  # locked or vanished: try next scan
                        tmp.unlink(missing_ok=True)
                        log.info("Sync skipped %s for now: %s", rel, exc)
                        continue
                    new = lib.transfers.upload(job_id, tmp, rel.rpartition("/")[2], size, folder_id,
                                               origin="sync")
                    index[rel] = {"size": size, "mtime": mtime, "job": new["id"], "file_id": new["file_id"]}
                    events.append(("updated" if old else "added", rel))
                    report["uploaded"] += 1
                for rel in [r for r in index if r not in seen]:
                    old = index.pop(rel)
                    fid = old.get("file_id")
                    if self._alive(fid):
                        try:
                            lib.trash(fid)
                            events.append(("trashed", rel))
                            report["trashed"] += 1
                        except Exception as exc:
                            log.warning("Sync could not trash %s: %s", rel, exc)
            except (SyncError, FolderError, UnknownFolderError, OSError) as exc:
                error = str(exc)
            with self._lock:
                if sid not in self._data["folders"]:
                    return report  # removed while scanning
                f["index"], f["dirs"], f["error"] = index, dirs, error
                for what, name in events:
                    self._event(f, what, name)
                f["last_scan_at"] = self.now()
                self._write()
        return report


class _Handler:
    """watchdog handler for one synced folder: any real change marks it dirty."""

    def __init__(self, sync: FolderSync, sid: str) -> None:
        self.sync, self.sid = sync, sid

    def dispatch(self, event) -> None:
        if getattr(event, "event_type", "") in ("opened", "closed_no_write"):
            return  # reads (SharD's own copy included) are not changes
        paths = [p for p in (getattr(event, "src_path", ""), getattr(event, "dest_path", "")) if p]
        if paths and all(_skip(os.path.basename(os.fsdecode(p))) for p in paths):
            return  # temp and lock files
        self.sync.changed(self.sid)
