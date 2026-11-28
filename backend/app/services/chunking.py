"""Split a file into bounded binary chunks and store them via an adapter.

Only a few chunks are held in memory at a time (one more than are being sent). Bytes are split as-is, with no
knowledge of the file format.
"""

from __future__ import annotations

import hashlib
from collections.abc import Callable
from concurrent.futures import FIRST_COMPLETED, Future, ThreadPoolExecutor, wait
from pathlib import Path

from app.services.encryption import OVERHEAD, FileCipher, MasterKey
from app.services.integrity import ChunkCorruptError, sha256_bytes
from app.services.manifest import ENCRYPTION_AES_GCM, ChunkEntry, Manifest
from app.services.retry import NO_RETRY, RetryPolicy, call_with_retries
from app.storage.base import ObjectTooLargeError, StorageAdapter, StorageError
from app.storage.ratelimit import limit_of, slot_of, workers_for


def _done(fn, *args) -> Future:
    """Run ``fn`` now and wrap the outcome like a pool's Future (one worker)."""
    fut: Future = Future()
    try:
        fut.set_result(fn(*args))
    except BaseException as exc:
        fut.set_exception(exc)
    return fut


def split_file(
    source: Path | str,
    adapter: StorageAdapter,
    chunk_size: int,
    original_filename: str | None = None,
    verify_after_store: bool = True,
    retry: RetryPolicy = NO_RETRY,
    master: MasterKey | None = None,
    file_uid: str = "",
    done: list[ChunkEntry] | None = None,
    wrapped_key: str | None = None,
    on_chunk: Callable[[list[ChunkEntry]], None] | None = None,
    check: Callable[[], None] | None = None,
    cleanup_on_error: bool = True,
) -> Manifest:
    """Store ``source`` as chunks and return its manifest.

    Transient put/get errors are retried per ``retry``. If the split still
    fails, chunks already stored for this file are deleted before the error
    is re-raised. (A write whose acknowledgement was lost cannot be seen here;
    reconciliation removes those orphans.)

    Resuming (durable upload jobs): ``done`` lists chunks already stored and
    verified by an earlier attempt, and ``wrapped_key`` is that attempt's file
    key. Those chunks are skipped; the source is only re-read to rebuild the
    whole-file hash. ``on_chunk`` is called with all entries after every newly
    stored chunk (to save a checkpoint and report progress); ``check`` runs
    after it and may raise to stop (cancel, app closing). With ``cleanup_on_error=False`` stored chunks are kept on failure so the
    job can resume.
    """
    source = Path(source)
    if chunk_size <= 0:
        raise ValueError("chunk_size must be positive")
    cap = adapter.capabilities.max_object_bytes
    overhead = OVERHEAD if master else 0
    if chunk_size + overhead > cap:
        raise ObjectTooLargeError(
            f"chunk_size {chunk_size} (+{overhead} encryption bytes) exceeds provider object cap {cap}"
        )
    cipher, wrapped = (None, None)
    if master:
        if not file_uid:
            raise ValueError("file_uid is required for encryption")
        if wrapped_key:
            cipher, wrapped = FileCipher.open(master, file_uid, wrapped_key), wrapped_key
        else:
            cipher, wrapped = FileCipher.create(master, file_uid)

    full_hash = hashlib.sha256()
    entries: list[ChunkEntry] = list(done or [])
    kept = len(entries)  # entries a failure leaves in place (cleanup_on_error=False)
    offset = 0
    workers = workers_for(adapter)
    # Pieces in flight: read/hash/encrypt of the next piece happens here while
    # earlier ones are being sent. The window follows the adapter's current
    # limit (not its maximum), so pieces don't sit in memory waiting for a
    # slot: memory stays at about (pieces moving now + 1) pieces.
    window = lambda: limit_of(adapter) + 1  # noqa: E731
    # Read-back check without holding a second copy of the piece, when the
    # adapter can hash a stored object as it streams in.
    stream_digest = getattr(adapter, "sha256_of", None)
    pending: dict[int, Future] = {}
    stored: dict[int, ChunkEntry] = {}  # finished but not yet in order

    def store(seq: int, at: int, length: int, digest: str, blob: bytes) -> ChunkEntry:
        blob_digest = sha256_bytes(blob) if cipher else digest
        with slot_of(adapter):
            ref = call_with_retries(lambda: adapter.put(blob), retry)
        try:
            if verify_after_store:
                with slot_of(adapter):
                    if callable(stream_digest):
                        back_digest = call_with_retries(lambda: stream_digest(ref), retry)
                    else:
                        back_digest = sha256_bytes(call_with_retries(lambda: adapter.get(ref), retry))
                if back_digest != blob_digest:
                    raise ChunkCorruptError(f"Chunk {seq} failed read-back check")
        except BaseException:
            delete_refs(adapter, [ref])
            raise
        return ChunkEntry(seq, at, length, digest, ref)

    def commit(block: bool) -> None:
        """Move finished pieces into ``entries`` in order; checkpoint each."""
        nonlocal kept
        while pending:
            seq = len(entries)
            fut = pending.get(seq)
            if fut is None:
                return
            if not block and not fut.done():
                return
            stored[seq] = fut.result()  # raises the piece's error
            del pending[seq]
            entries.append(stored.pop(seq))
            if on_chunk:
                on_chunk(entries)
            kept = len(entries)
            if check:
                check()

    pool = ThreadPoolExecutor(max_workers=workers, thread_name_prefix="shard-up") if workers > 1 else None
    try:
        with open(source, "rb") as f:
            for entry in entries:  # already stored: only rebuild the hash
                data = f.read(entry.length)
                if len(data) != entry.length or sha256_bytes(data) != entry.sha256:
                    raise ChunkCorruptError(f"Source changed since chunk {entry.sequence} was stored")
                full_hash.update(data)
                offset += len(data)
            seq = len(entries)
            while data := f.read(chunk_size):
                digest = sha256_bytes(data)
                full_hash.update(data)
                blob = cipher.encrypt(seq, data) if cipher else data
                if pool is None:
                    pending[seq] = _done(store, seq, offset, len(data), digest, blob)
                else:
                    pending[seq] = pool.submit(store, seq, offset, len(data), digest, blob)
                offset += len(data)
                del data, blob
                seq += 1
                commit(block=len(pending) >= window())
                while len(pending) >= window():
                    wait([pending[min(pending)]], return_when=FIRST_COMPLETED)
                    commit(block=False)
            commit(block=True)
    except BaseException:
        # stop sending, then delete every piece not checkpointed (never resumed from)
        for fut in pending.values():
            fut.cancel()
        refs = [e.storage_ref for e in entries[0 if cleanup_on_error else kept:]]
        for fut in pending.values():
            try:
                refs.append(fut.result().storage_ref)
            except BaseException:
                pass
        refs += [e.storage_ref for e in stored.values()]
        delete_refs(adapter, refs)
        raise
    finally:
        if pool is not None:
            pool.shutdown(wait=True, cancel_futures=True)

    manifest = Manifest(
        original_filename=original_filename or source.name,
        size_bytes=offset,
        sha256=full_hash.hexdigest(),
        chunk_size=chunk_size,
        provider=adapter.capabilities.name,
        chunks=entries,
    )
    if master:
        manifest.encryption_scheme = ENCRYPTION_AES_GCM
        manifest.key_ref = master.key_ref
        manifest.wrapped_key = wrapped
        manifest.file_uid = file_uid
    manifest.validate()
    return manifest


def delete_stored_chunks(manifest: Manifest, adapter: StorageAdapter) -> None:
    delete_refs(adapter, [c.storage_ref for c in manifest.chunks])


def delete_refs(adapter: StorageAdapter, refs: list[str]) -> None:
    for ref in refs:
        try:
            adapter.delete(ref)
        except StorageError:
            pass  # best effort; reconciliation removes anything left behind
