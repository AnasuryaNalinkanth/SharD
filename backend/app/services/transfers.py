"""Durable transfer jobs: uploads and downloads that survive a closed app.

Each job is a small JSON file under ``<user>/transfers/`` and is rewritten
after every stored piece, so after a crash, a closed window or a dropped
connection the job continues from the next piece instead of starting over:

- Upload: the received bytes are kept as ``<job>.src`` until the file is
  stored. The JSON lists the pieces already stored and verified, plus the
  file's wrapped key, so resumed pieces use the same key.
- Download: the partial file ``<job>.part`` is its own checkpoint (pieces in
  it are re-checked against the manifest's per-piece hashes on resume).
- Zip (a folder or several files saved as one .zip): each file is rebuilt and
  verified into ``<job>.item``, then added to ``<job>.part``. A zip that is
  interrupted starts again from the first file.

Transient errors (network, Discord 5xx, rate limits) are retried per piece by
the engine and then for the whole transfer here, with growing waits, before a
job is marked failed. A failed job keeps its progress and can be retried.
Cancelling stops after the current piece and deletes what the job stored.

One worker thread runs one job at a time; inside a job, pieces move several
at once on Discord (see chunking.split_file and reconstruction.fetch_pieces),
with memory bounded to a few pieces. Each job reports its speed (averaged
over the last 20 seconds) and time left.
"""

from __future__ import annotations

import json
import mimetypes
import zipfile
import logging
import os
import threading
import time
import uuid
from collections import deque
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import TYPE_CHECKING

from app.core import power
from app.services.activity import human_size, quoted
from app.services.chunking import delete_refs, split_file
from app.services.encryption import FileCipher
from app.services.manifest import ChunkEntry, expected_chunk_count
from app.services.manifest_store import UnknownFileError, new_file_id
from app.services.reconstruction import move_into_place, restore_resumable
from app.storage.base import StorageError, TransientStorageError

if TYPE_CHECKING:
    from app.services.library import Library

log = logging.getLogger("shard.transfers")

ACTIVE = ("queued", "running", "retrying")
FINISHED = ("done", "cancelled")


class TransferCancelled(Exception):
    pass


class _Stopping(Exception):
    """The library is closing (sign out / exit); the job resumes next time."""


class TransferNotFound(KeyError):
    pass


@dataclass
class Job:
    id: str
    kind: str  # "upload" | "download"
    name: str
    size: int
    file_id: str
    state: str = "queued"  # queued, running, retrying, done, failed, cancelled
    done_bytes: int = 0
    done_chunks: int = 0
    total_chunks: int = 0
    error: str | None = None
    attempt: int = 0
    retry_at: float | None = None
    cancelling: bool = False
    created_at: float = field(default_factory=time.time)
    # upload
    provider: str = ""
    chunk_size: int = 0
    key_ref: str | None = None
    wrapped_key: str | None = None
    entries: list[dict] = field(default_factory=list)
    folder_id: str = ""  # where the new file goes ("" = top level)
    origin: str = ""  # "" (the user), "sync" (folder sync), "link" (saved from a share link)
    # download / zip
    dest: str = ""
    items: list[dict] = field(default_factory=list)  # zip: [{"file_id", "arc"}]
    direct_bytes: int = 0  # bytes that came straight from another PC instead of Discord
    direct_from: str = ""

    def public(self) -> dict:
        return {
            "id": self.id, "kind": self.kind, "name": self.name, "size": self.size,
            "file_id": self.file_id, "state": self.state, "done_bytes": self.done_bytes,
            "done_chunks": self.done_chunks, "total_chunks": self.total_chunks,
            "error": self.error, "attempt": self.attempt, "retry_at": self.retry_at,
            "cancelling": self.cancelling, "created_at": self.created_at,
            "dest": self.dest or None, "direct_bytes": self.direct_bytes, "direct_from": self.direct_from,
        }


@dataclass(frozen=True)
class TransferRetry:
    """Whole-transfer retries, after the engine's quick per-piece retries."""

    attempts: int = 8
    base_delay: float = 5.0
    max_delay: float = 60.0

    def delay_for(self, attempt: int) -> float:
        return min(self.max_delay, self.base_delay * (2 ** (attempt - 1)))


class TransferManager:
    def __init__(self, library: "Library", root: Path | str, retry: TransferRetry = TransferRetry()) -> None:
        self.library = library
        self.root = Path(root)
        self.root.mkdir(parents=True, exist_ok=True)
        self.retry = retry
        self._lock = threading.Lock()
        self._jobs: dict[str, Job] = {}
        self._queue: deque[str] = deque()
        self._cancel: set[str] = set()
        self._current: str | None = None
        self._kick = threading.Condition(self._lock)
        self._stop = False
        self._closed = False  # close() pauses until start() is called again
        self._worker: threading.Thread | None = None
        self._rates: dict[str, deque] = {}  # job id -> recent (time, done bytes), for speed and ETA
        self._load()

    # --- persistence ---------------------------------------------------------

    def _json(self, job_id: str) -> Path:
        return self.root / f"{job_id}.json"

    def src_path(self, job_id: str) -> Path:
        return self.root / f"{job_id}.src"

    def _part(self, job_id: str) -> Path:
        return self.root / f"{job_id}.part"

    def _item(self, job_id: str) -> Path:
        return self.root / f"{job_id}.item"

    def _save(self, job: Job) -> None:
        tmp = self.root / f"{job.id}.json.tmp"
        tmp.write_text(json.dumps(asdict(job)), encoding="utf-8")
        os.replace(tmp, self._json(job.id))

    def _forget_files(self, job: Job) -> None:
        for p in (self._json(job.id), self.src_path(job.id), self._part(job.id), self._item(job.id)):
            p.unlink(missing_ok=True)

    def _load(self) -> None:
        for p in self.root.glob("*.tmp"):
            p.unlink(missing_ok=True)
        jobs = []
        for p in self.root.glob("*.json"):
            try:
                job = Job(**json.loads(p.read_text(encoding="utf-8")))
            except (ValueError, TypeError) as exc:
                log.warning("Skipping unreadable transfer %s: %s", p.name, exc)
                continue
            job.cancelling = False
            if job.state in ("running", "retrying"):
                job.state, job.retry_at = "queued", None
            if job.kind == "upload" and not self.src_path(job.id).exists() and job.state != "failed":
                job.state, job.error = "failed", "The local copy of this upload is gone. Upload the file again."
            jobs.append(job)
        known = {j.id for j in jobs}
        for p in self.root.iterdir():  # leftovers of jobs that no longer exist
            if p.suffix in (".src", ".part", ".recv", ".item") and p.stem not in known:
                p.unlink(missing_ok=True)
        for job in sorted(jobs, key=lambda j: j.created_at):
            self._jobs[job.id] = job
            if job.state == "queued":
                self._queue.append(job.id)

    def pause(self, timeout: float = 30.0) -> bool:
        """Stop the worker after its current piece (jobs stay queued); True
        once it has stopped. ``resume`` starts it again."""
        self.close(timeout=timeout)
        with self._lock:
            worker = self._worker
        return worker is None or not worker.is_alive()

    def resume(self) -> None:
        self.start()

    def rewrap_keys(self, fn) -> int:
        """Unfinished uploads keep their file key wrapped by a master key; after
        a key change ``fn(file_id, key_ref, wrapped_key) -> (key_ref, wrapped_key)``
        moves them to the new one. Call only while paused. Returns how many changed."""
        changed = 0
        with self._lock:
            jobs = [j for j in self._jobs.values() if j.kind == "upload" and j.wrapped_key]
        for job in jobs:
            ref, wrapped = fn(job.file_id, job.key_ref, job.wrapped_key)
            if (ref, wrapped) != (job.key_ref, job.wrapped_key):
                job.key_ref, job.wrapped_key = ref, wrapped
                self._save(job)
                changed += 1
        return changed

    def key_refs(self) -> set[str]:
        with self._lock:
            return {j.key_ref for j in self._jobs.values() if j.kind == "upload" and j.key_ref}

    def held_refs(self) -> set[str]:
        """Pieces stored by unfinished uploads (startup cleanup must keep them)."""
        with self._lock:
            return {e["storage_ref"] for j in self._jobs.values() if j.kind == "upload" for e in j.entries}

    # --- public API ----------------------------------------------------------

    RATE_WINDOW = 20.0  # seconds of progress the speed is averaged over

    def _sample(self, job: Job) -> None:
        now = time.monotonic()
        q = self._rates.setdefault(job.id, deque())
        q.append((now, job.done_bytes))
        while len(q) > 2 and now - q[1][0] > self.RATE_WINDOW:
            q.popleft()

    def _public(self, job: Job) -> dict:
        out = job.public()
        speed = eta = None
        q = self._rates.get(job.id)
        if job.state == "running" and q and len(q) >= 2:
            (t0, b0), (t1, b1) = q[0], q[-1]
            now = time.monotonic()
            if b1 > b0 and now > t0:
                speed = (b1 - b0) / max(now - t0, t1 - t0)
                eta = max(0.0, (job.size - job.done_bytes) / speed) if speed else None
        out["speed"], out["eta"] = speed, eta  # bytes per second, seconds left
        return out

    def list(self) -> list[dict]:
        with self._lock:
            return [self._public(j) for j in sorted(self._jobs.values(), key=lambda j: j.created_at, reverse=True)]

    def get(self, job_id: str) -> dict:
        with self._lock:
            return self._public(self._get(job_id))

    def _get(self, job_id: str) -> Job:
        try:
            return self._jobs[job_id]
        except KeyError:
            raise TransferNotFound(job_id) from None

    def new_upload_path(self) -> tuple[str, Path]:
        """Where the API writes received bytes (renamed to ``.src`` when queued)."""
        job_id = uuid.uuid4().hex
        return job_id, self.root / f"{job_id}.recv"

    def upload(self, job_id: str, received: Path, name: str, size: int, folder_id: str = "",
               origin: str = "") -> dict:
        engine = self.library.engine
        file_id = new_file_id()
        job = Job(id=job_id, kind="upload", name=name, size=size, file_id=file_id,
                  provider=engine.adapter.capabilities.name, chunk_size=engine.chunk_size,
                  total_chunks=expected_chunk_count(size, engine.chunk_size), folder_id=folder_id,
                  origin=origin)
        if engine.encrypt:
            master = engine.keyring.primary
            _, job.wrapped_key = FileCipher.create(master, file_id)
            job.key_ref = master.key_ref
        os.replace(received, self.src_path(job_id))
        return self._enqueue(job)

    def download(self, file_id: str, dest: Path | str) -> dict:
        manifest = self.library.engine.store.load(file_id)
        job = Job(id=uuid.uuid4().hex, kind="download", name=manifest.original_filename,
                  size=manifest.size_bytes, file_id=file_id, total_chunks=len(manifest.chunks),
                  dest=str(dest))
        return self._enqueue(job)

    def zip(self, items: list[tuple[str, str]], dest: Path | str, name: str) -> dict:
        """Save several files as one .zip: ``items`` is [(file id, path in the zip)]."""
        store = self.library.engine.store
        manifests = [(fid, arc, store.load(fid)) for fid, arc in items]
        job = Job(id=uuid.uuid4().hex, kind="zip", name=name, file_id="",
                  size=sum(m.size_bytes for _, _, m in manifests),
                  total_chunks=sum(len(m.chunks) for _, _, m in manifests), dest=str(dest),
                  items=[{"file_id": fid, "arc": arc} for fid, arc, _ in manifests])
        return self._enqueue(job)

    def _enqueue(self, job: Job) -> dict:
        self._save(job)
        with self._lock:
            self._jobs[job.id] = job
            self._queue.append(job.id)
            self._kick.notify_all()
        self._autostart()
        return job.public()

    def cancel(self, job_id: str) -> dict:
        with self._lock:
            job = self._get(job_id)
            if job.state in FINISHED:
                return job.public()
            if self._current == job_id:  # the worker stops after this piece
                self._cancel.add(job_id)
                job.cancelling = True
                self._kick.notify_all()
                return job.public()
            if job_id in self._queue:
                self._queue.remove(job_id)
        self._discard(job)  # queued or failed: clean up here
        return job.public()

    def retry_job(self, job_id: str) -> dict:
        with self._lock:
            job = self._get(job_id)
            if job.state != "failed":
                return job.public()
            if job.kind == "upload" and not self.src_path(job_id).exists():
                raise StorageError("The local copy of this upload is gone. Upload the file again.")
            job.state, job.error, job.attempt, job.retry_at = "queued", None, 0, None
            self._save(job)
            self._queue.append(job_id)
            self._kick.notify_all()
        self._autostart()
        return job.public()

    def clear_finished(self) -> None:
        with self._lock:
            for jid in [j.id for j in self._jobs.values() if j.state in FINISHED]:
                del self._jobs[jid]

    def _autostart(self) -> None:
        if not self._closed:
            self.start()

    def start(self) -> None:
        with self._lock:
            self._stop = self._closed = False
            if self._worker is not None and self._worker.is_alive():
                return
            self._worker = threading.Thread(target=self._loop, name="shard-transfers", daemon=True)
            self._worker.start()

    def close(self, timeout: float | None = None) -> None:
        """Stop after the current piece; unfinished jobs resume on next open."""
        with self._lock:
            self._stop = self._closed = True
            self._kick.notify_all()
            worker = self._worker
        if worker is not None and timeout:
            worker.join(timeout)

    def wait_idle(self, timeout: float = 10.0) -> bool:
        """For tests: wait until nothing is queued or running."""
        end = time.time() + timeout
        while time.time() < end:
            with self._lock:
                if self._current is None and (not self._queue or self._closed):
                    return True
            time.sleep(0.01)
        return False

    # --- worker --------------------------------------------------------------

    def _loop(self) -> None:
        moving = False  # told the power module a transfer is running
        try:
            while True:
                with self._lock:
                    idle = not self._queue and not self._stop
                if idle and moving:  # queue drained: efficiency mode, give memory back
                    moving = False
                    power.busy(False)
                with self._lock:
                    while not self._queue and not self._stop:
                        self._kick.wait()
                    if self._stop:
                        return
                if not moving:
                    moving = True
                    power.busy(True)
                self._next_job()
        finally:
            if moving:
                power.busy(False)

    def _next_job(self) -> None:
        """Run the job at the front of the queue (skipped if it is no longer queued)."""
        with self._lock:
            if self._stop or not self._queue:
                return
            job = self._jobs.get(self._queue.popleft())
            if job is None or job.state != "queued":
                return
            self._current = job.id
        try:
            self._run(job)
        except Exception:  # never let the worker die
            log.exception("Transfer %s crashed", job.id)
        finally:
            with self._lock:
                self._current = None
                self._cancel.discard(job.id)

    def _check(self, job: Job) -> None:
        if job.id in self._cancel:
            raise TransferCancelled()
        if self._stop:
            raise _Stopping()

    def _run(self, job: Job) -> None:
        while True:
            try:
                self._check(job)
                job.state, job.retry_at = "running", None
                self._rates.pop(job.id, None)
                self._save(job)
                if job.kind == "upload":
                    self._do_upload(job)
                elif job.kind == "zip":
                    self._do_zip(job)
                else:
                    self._do_download(job)
                job.state, job.error, job.done_bytes, job.done_chunks = "done", None, job.size, job.total_chunks
                self._forget_files(job)
                self._rates.pop(job.id, None)
                self._record_done(job)
                return
            except TransferCancelled:
                self._discard(job)
                return
            except _Stopping:
                job.state = "queued"
                self._save(job)
                with self._lock:
                    self._queue.appendleft(job.id)
                return
            except TransientStorageError as exc:
                job.attempt += 1
                if job.attempt >= self.retry.attempts:
                    self._fail(job, f"{exc} (gave up after {job.attempt} tries; press Retry to continue)")
                    return
                delay = self.retry.delay_for(job.attempt)
                job.state, job.error, job.retry_at = "retrying", str(exc), time.time() + delay
                self._save(job)
                log.info("Transfer %s: %s; retrying in %.0fs", job.id, exc, delay)
                with self._lock:  # woken early by cancel or close
                    self._kick.wait_for(lambda: self._stop or job.id in self._cancel, timeout=delay)
            except UnknownFileError:
                self._fail(job, "This file was deleted from SharD.")
                return
            except Exception as exc:
                self._fail(job, str(exc) or type(exc).__name__)
                return

    def _record_done(self, job: Job) -> None:
        """Activity log. Folder sync uploads aren't logged one by one (the
        Sync page lists them); starting and stopping a sync is."""
        size = human_size(job.size)
        if job.kind == "upload" and job.origin == "link":
            self.library.record("link_saved", f"Saved {quoted(job.name)} ({size}) from a shared link",
                                files=[job.file_id])
        elif job.kind == "upload" and job.origin != "sync":
            self.library.record("upload", f"Uploaded {quoted(job.name)} ({size})", files=[job.file_id])
        elif job.kind == "download":
            self.library.record("download", f"Downloaded {quoted(job.name)} ({size}) to {quoted(Path(job.dest).parent.name or job.dest)}",
                                files=[job.file_id])
        elif job.kind == "zip":
            n = len(job.items)
            self.library.record("download", f"Downloaded {n} file{'s' if n != 1 else ''} as {quoted(job.name)} ({size})",
                                files=[i["file_id"] for i in job.items[:50]])

    def _fail(self, job: Job, message: str) -> None:
        log.warning("Transfer %s (%s) failed: %s", job.id, job.name, message)
        job.state, job.error, job.retry_at = "failed", message, None
        self._save(job)

    def _discard(self, job: Job) -> None:
        """Cancel: delete pieces an unfinished upload stored, and local copies."""
        if job.kind == "upload" and job.entries and not self.library.engine.store.exists(job.file_id):
            adapter = self.library.engine.adapters.get(job.provider)
            if adapter is not None:
                delete_refs(adapter, [e["storage_ref"] for e in job.entries])
        self._forget_files(job)
        with self._lock:
            job.state, job.cancelling, job.retry_at, job.entries = "cancelled", False, None, []

    def _do_upload(self, job: Job) -> None:
        engine = self.library.engine
        src = self.src_path(job.id)
        if not engine.store.exists(job.file_id):
            adapter = engine.adapters.get(job.provider)
            if adapter is None:
                raise StorageError(f"This upload was going to '{job.provider}', which is no longer set up")
            master = engine.keyring.get(job.key_ref) if job.key_ref else None

            def on_chunk(entries: list[ChunkEntry]) -> None:
                job.entries = [asdict(e) for e in entries]
                job.done_chunks = len(entries)
                job.done_bytes = entries[-1].offset + entries[-1].length
                self._save(job)
                self._sample(job)

            done = [ChunkEntry(**e) for e in job.entries]
            job.done_chunks = len(done)
            job.done_bytes = sum(e.length for e in done)
            self._sample(job)
            manifest = split_file(
                src, adapter, job.chunk_size, original_filename=job.name, retry=engine.retry,
                master=master, file_uid=job.file_id, done=done, wrapped_key=job.wrapped_key,
                on_chunk=on_chunk, check=lambda: self._check(job), cleanup_on_error=False,
            )
            self._check(job)  # last chance to cancel before the file appears
            folders = self.library.folders
            if job.folder_id and folders.exists(job.folder_id) and not folders.in_trash(job.folder_id):
                manifest.folder_id = job.folder_id  # else the top level: its folder went away
            engine.store.save(job.file_id, manifest)
        self.library.finish_add(job.file_id, src)

    def _do_zip(self, job: Job) -> None:
        engine = self.library.engine
        part, item = self._part(job.id), self._item(job.id)
        part.unlink(missing_ok=True)
        base_chunks = base_bytes = 0
        job.done_chunks = job.done_bytes = job.direct_bytes = 0
        with zipfile.ZipFile(part, "w", allowZip64=True) as zf:
            for it in job.items:
                try:
                    manifest = engine.store.load(it["file_id"])
                except UnknownFileError:  # deleted since: leave it out
                    continue

                peer = self._peer_source(it["file_id"], manifest)
                direct_base = job.direct_bytes

                def on_chunk(done_chunks: int, done_bytes: int) -> None:
                    job.done_chunks, job.done_bytes = base_chunks + done_chunks, base_bytes + done_bytes
                    self._note_direct(job, peer, direct_base)
                    self._sample(job)
                    self._check(job)

                item.unlink(missing_ok=True)
                restore_resumable(manifest, engine.adapter_for(manifest), item,
                                  retry=engine.retry, keyring=engine.keyring, on_chunk=on_chunk, peer=peer)
                mime = mimetypes.guess_type(manifest.original_filename)[0] or ""
                packed = mime.startswith(("image/", "video/", "audio/")) or "zip" in mime or "compressed" in mime
                zf.write(item, it["arc"], compress_type=zipfile.ZIP_STORED if packed else zipfile.ZIP_DEFLATED)
                item.unlink(missing_ok=True)
                base_chunks += len(manifest.chunks)
                base_bytes += manifest.size_bytes
                self._check(job)
        dest = Path(job.dest)
        dest.parent.mkdir(parents=True, exist_ok=True)
        move_into_place(part, dest)

    def _do_download(self, job: Job) -> None:
        engine = self.library.engine
        manifest = engine.store.load(job.file_id)

        peer = self._peer_source(job.file_id, manifest)
        direct_base = job.direct_bytes  # from an earlier, interrupted attempt

        def on_chunk(done_chunks: int, done_bytes: int) -> None:
            job.done_chunks, job.done_bytes = done_chunks, done_bytes
            self._note_direct(job, peer, direct_base)
            self._sample(job)
            self._check(job)

        part = restore_resumable(manifest, engine.adapter_for(manifest), self._part(job.id),
                                 retry=engine.retry, keyring=engine.keyring, on_chunk=on_chunk, peer=peer)
        dest = Path(job.dest)
        dest.parent.mkdir(parents=True, exist_ok=True)
        move_into_place(part, dest)
        seeds = getattr(getattr(self.library, "peer", None), "seeds", None)
        if seeds is not None:  # this PC can now serve the file to your other PCs
            seeds.add(job.file_id, dest)

    def _peer_source(self, file_id: str, manifest):
        peer = getattr(self.library, "peer", None)
        if peer is None:
            return None
        try:
            return peer.own_source(file_id, manifest)
        except Exception as exc:
            log.info("Direct transfer not available: %s", exc)
            return None

    @staticmethod
    def _note_direct(job: Job, peer, base: int) -> None:
        if peer is not None and peer.bytes:
            job.direct_bytes = base + peer.bytes
            job.direct_from = peer.peer_name
