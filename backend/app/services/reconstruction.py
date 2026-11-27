"""Rebuild a file from its manifest, verifying every chunk and the result.

Chunks are written in sequence to a temporary file. The destination only
appears once the full size and SHA-256 match, so a failed restore never
leaves a partial file at ``dest``.
"""

from __future__ import annotations

import hashlib
import os
import shutil
import tempfile
from collections.abc import Callable
from pathlib import Path

from app.services.chunk_io import cipher_for, read_chunk
from app.services.encryption import Keyring
from app.services.integrity import IntegrityError, sha256_bytes
from app.services.manifest import Manifest
from app.services.retry import NO_RETRY, RetryPolicy
from app.storage.base import StorageAdapter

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
) -> Path:
    manifest.validate()
    cipher = cipher_for(manifest, keyring)
    dest = Path(dest)
    if dest.exists() and not overwrite:
        raise FileExistsError(dest)
    staging = Path(staging_dir) if staging_dir is not None else dest.parent
    staging.mkdir(parents=True, exist_ok=True)

    fd, tmp_name = tempfile.mkstemp(prefix=STAGING_PREFIX, suffix=STAGING_SUFFIX, dir=staging)
    tmp = Path(tmp_name)
    try:
        full_hash = hashlib.sha256()
        written = 0
        with os.fdopen(fd, "wb") as out:
            for chunk in manifest.chunks:
                data = read_chunk(adapter, chunk, cipher, retry)
                out.write(data)
                full_hash.update(data)
                written += len(data)
            out.flush()
            os.fsync(out.fileno())

        if written != manifest.size_bytes:
            raise IntegrityError(f"Restored {written} bytes, expected {manifest.size_bytes}")
        if full_hash.hexdigest() != manifest.sha256:
            raise IntegrityError("Restored file SHA-256 does not match manifest")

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


def restore_resumable(
    manifest: Manifest,
    adapter: StorageAdapter,
    part: Path | str,
    retry: RetryPolicy = NO_RETRY,
    keyring: Keyring | None = None,
    on_chunk: Callable[[int, int], None] | None = None,
) -> Path:
    """Rebuild ``manifest`` into ``part``, continuing a partial earlier attempt.

    Pieces already in ``part`` are checked against the manifest's per-piece
    SHA-256 and kept; fetching starts at the first missing or bad piece. So the
    partial file itself is the checkpoint, and a crash mid-download loses at
    most the piece being written. ``on_chunk(done_chunks, done_bytes)`` runs
    after every piece (and may raise to cancel). Returns ``part`` once the full
    size and SHA-256 match.
    """
    manifest.validate()
    cipher = cipher_for(manifest, keyring)
    part = Path(part)
    part.parent.mkdir(parents=True, exist_ok=True)
    full_hash = hashlib.sha256()
    with open(part, "a+b") as out:
        out.seek(0)
        start = 0
        for chunk in manifest.chunks:  # keep the verified prefix
            data = out.read(chunk.length)
            if len(data) != chunk.length or sha256_bytes(data) != chunk.sha256:
                break
            full_hash.update(data)
            start += 1
        written = manifest.chunks[start].offset if start < len(manifest.chunks) else manifest.size_bytes
        out.truncate(written)
        out.seek(written)
        if on_chunk:
            on_chunk(start, written)
        for chunk in manifest.chunks[start:]:
            data = read_chunk(adapter, chunk, cipher, retry)
            out.write(data)
            full_hash.update(data)
            written += len(data)
            out.flush()
            if on_chunk:
                on_chunk(chunk.sequence + 1, written)
        os.fsync(out.fileno())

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
