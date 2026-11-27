"""Split a file into bounded binary chunks and store them via an adapter.

Only one chunk is held in memory at a time. Bytes are split as-is, with no
knowledge of the file format.
"""

from __future__ import annotations

import hashlib
from collections.abc import Callable
from pathlib import Path

from app.services.encryption import OVERHEAD, FileCipher, MasterKey
from app.services.integrity import ChunkCorruptError, sha256_bytes
from app.services.manifest import ENCRYPTION_AES_GCM, ChunkEntry, Manifest
from app.services.retry import NO_RETRY, RetryPolicy, call_with_retries
from app.storage.base import ObjectTooLargeError, StorageAdapter, StorageError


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
    try:
        with open(source, "rb") as f:
            for entry in entries:  # already stored: only rebuild the hash
                data = f.read(entry.length)
                if len(data) != entry.length or sha256_bytes(data) != entry.sha256:
                    raise ChunkCorruptError(f"Source changed since chunk {entry.sequence} was stored")
                full_hash.update(data)
                offset += len(data)
            while data := f.read(chunk_size):
                digest = sha256_bytes(data)
                blob = cipher.encrypt(len(entries), data) if cipher else data
                blob_digest = sha256_bytes(blob) if cipher else digest
                ref = call_with_retries(lambda: adapter.put(blob), retry)
                entries.append(ChunkEntry(len(entries), offset, len(data), digest, ref))
                if verify_after_store:
                    stored = call_with_retries(lambda: adapter.get(ref), retry)
                    if sha256_bytes(stored) != blob_digest:
                        raise ChunkCorruptError(f"Chunk {len(entries) - 1} failed read-back check")
                full_hash.update(data)
                offset += len(data)
                if on_chunk:
                    on_chunk(entries)
                kept = len(entries)
                if check:
                    check()
    except BaseException:
        # a chunk that was stored but not checkpointed is never resumed from
        delete_refs(adapter, [e.storage_ref for e in entries[0 if cleanup_on_error else kept :]])
        raise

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
