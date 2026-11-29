"""Rebuild a file from its manifest, verifying every chunk and the result.

Chunks are fetched (several at once on Discord) and written at their
offsets in a temporary file. The destination only
appears once the full size and SHA-256 match, so a failed restore never
leaves a partial file at ``dest``.
"""

from __future__ import annotations

import hashlib
import os
import shutil
import tempfile
from collections.abc import Callable
from concurrent.futures import FIRST_COMPLETED, Future, ThreadPoolExecutor, wait
from pathlib import Path

from app.services.chunk_io import cipher_for, read_chunk
from app.services.encryption import Keyring
from app.services.integrity import IntegrityError, sha256_bytes
from app.services.manifest import ChunkEntry, Manifest
from app.services.retry import NO_RETRY, RetryPolicy
from app.storage.base import StorageAdapter, StorageError
from app.storage.ratelimit import slot_of, workers_for

STAGING_PREFIX = ".shard-"
STAGING_SUFFIX = ".part"


def reconstruct_file(
    manifest: Manifest,
    adapter: StorageAdapter,
    dest: Path | str,
    staging_dir: Path | str | None = None,
    overwrite: bool = False,
    retry: RetryPolicy = NO_RETRY,
    keyring: Keyring | None = None,
    peer=None,
) -> Path:
    manifest.validate()
    cipher_for(manifest, keyring)  # fail before any work if the key is missing
    dest = Path(dest)
    if dest.exists() and not overwrite:
        raise FileExistsError(dest)
    staging = Path(staging_dir) if staging_dir is not None else dest.parent
    staging.mkdir(parents=True, exist_ok=True)

    fd, tmp_name = tempfile.mkstemp(prefix=STAGING_PREFIX, suffix=STAGING_SUFFIX, dir=staging)
    os.close(fd)
    tmp = Path(tmp_name)
    try:
        restore_resumable(manifest, adapter, tmp, retry=retry, keyring=keyring, peer=peer)
        try:
            os.replace(tmp, dest)
        except OSError:
            # e.g. staging on a different drive than dest
            shutil.copyfile(tmp, dest)
            tmp.unlink(missing_ok=True)
        return dest
    except BaseException:
        tmp.unlink(missing_ok=True)
        raise


def fetch_pieces(
    adapter: StorageAdapter,
    chunks: list[ChunkEntry],
    cipher,
    retry: RetryPolicy,
    write: Callable[[ChunkEntry, bytes], None],
    peer=None,
) -> None:
    """Fetch, decrypt and verify ``chunks``, several at once when the adapter
    allows it (Discord), and hand each to ``write`` in this thread as it
    arrives (any order). Download links are fetched in batches first. At most
    about ``2 x workers`` pieces are held in memory.

    ``peer`` (a ``PeerSource``) is asked first for each piece: it returns the
    verified plaintext from another PC, or None, and then the piece comes
    from the adapter as usual. So a direct link speeds a download up but
    can never break it."""
    if not chunks:
        return
    prefetch = getattr(adapter, "prefetch_urls", None)
    if callable(prefetch) and len(chunks) > 1:
        try:
            prefetch([c.storage_ref for c in chunks])
        except StorageError:
            pass  # each piece is looked up on its own instead

    def fetch(c: ChunkEntry) -> bytes:
        if peer is not None:
            try:
                data = peer.fetch(c)
            except Exception:  # never let a direct link fail the download
                data = None
            if data is not None:
                return data
        with slot_of(adapter):
            return read_chunk(adapter, c, cipher, retry)

    workers = workers_for(adapter)
    if workers <= 1:
        for c in chunks:
            write(c, fetch(c))
        return
    window = 2 * workers
    todo = iter(chunks)
    running: dict[Future, ChunkEntry] = {}
    with ThreadPoolExecutor(max_workers=workers, thread_name_prefix="shard-down") as pool:
        try:
            for c in todo:
                running[pool.submit(fetch, c)] = c
                if len(running) >= window:
                    break
            while running:
                finished, _ = wait(running, return_when=FIRST_COMPLETED)
                for fut in finished:
                    c = running.pop(fut)
                    write(c, fut.result())
                    nxt = next(todo, None)
                    if nxt is not None:
                        running[pool.submit(fetch, nxt)] = nxt
        except BaseException:
            for fut in running:
                fut.cancel()
            raise


def restore_resumable(
    manifest: Manifest,
    adapter: StorageAdapter,
    part: Path | str,
    retry: RetryPolicy = NO_RETRY,
    keyring: Keyring | None = None,
    on_chunk: Callable[[int, int], None] | None = None,
    peer=None,
) -> Path:
    """Rebuild ``manifest`` into ``part``, continuing a partial earlier attempt.

    Pieces already in ``part`` (at their offsets) are checked against the
    manifest's per-piece SHA-256 and kept; only missing or bad pieces are
    fetched, several at once, each written at its own offset. So the partial
    file itself is the checkpoint, and a crash mid-download loses at most the
    pieces being written. ``on_chunk(done_chunks, done_bytes)`` runs after
    every piece (and may raise to cancel). Returns ``part`` once the full
    size and SHA-256 match.
    """
    manifest.validate()
    cipher = cipher_for(manifest, keyring)
    part = Path(part)
    part.parent.mkdir(parents=True, exist_ok=True)
    with open(part, "r+b" if part.exists() else "w+b") as out:
        have = os.fstat(out.fileno()).st_size
        missing = []
        done_chunks = done_bytes = 0
        for chunk in manifest.chunks:  # keep pieces already written and intact
            if chunk.offset + chunk.length <= have:
                out.seek(chunk.offset)
                if sha256_bytes(out.read(chunk.length)) == chunk.sha256:
                    done_chunks += 1
                    done_bytes += chunk.length
                    continue
            missing.append(chunk)
        out.truncate(manifest.size_bytes)
        if on_chunk:
            on_chunk(done_chunks, done_bytes)

        def write(chunk: ChunkEntry, data: bytes) -> None:
            nonlocal done_chunks, done_bytes
            out.seek(chunk.offset)
            out.write(data)
            done_chunks += 1
            done_bytes += len(data)
            if on_chunk:
                on_chunk(done_chunks, done_bytes)

        fetch_pieces(adapter, missing, cipher, retry, write, peer=peer)
        out.flush()
        os.fsync(out.fileno())

    full_hash = hashlib.sha256()
    written = 0
    with open(part, "rb") as f:
        while block := f.read(4 * 1024 * 1024):
            full_hash.update(block)
            written += len(block)
    if written != manifest.size_bytes:
        raise IntegrityError(f"Restored {written} bytes, expected {manifest.size_bytes}")
    if full_hash.hexdigest() != manifest.sha256:
        part.unlink(missing_ok=True)  # don't resume from a bad copy
        raise IntegrityError("Restored file SHA-256 does not match manifest")
    return part


def move_into_place(src: Path, dest: Path) -> Path:
    """Move a finished file to ``dest`` (copy if it is on another drive)."""
    try:
        os.replace(src, dest)
    except OSError:
        shutil.copyfile(src, dest)
        src.unlink(missing_ok=True)
    return dest
