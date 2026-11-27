"""Read one stored piece back as verified plaintext (shared by restore and scan)."""

from __future__ import annotations

from app.services.encryption import FileCipher, Keyring, MissingKeyError
from app.services.integrity import ChunkCorruptError, ChunkMissingError, sha256_bytes
from app.services.manifest import ChunkEntry, Manifest
from app.services.retry import NO_RETRY, RetryPolicy, call_with_retries
from app.storage.base import ObjectNotFoundError, StorageAdapter


def cipher_for(manifest: Manifest, keyring: Keyring | None) -> FileCipher | None:
    if not manifest.encrypted:
        return None
    if keyring is None:
        raise MissingKeyError("This file is encrypted but no keyring is configured")
    master = keyring.get(manifest.key_ref)
    return FileCipher.open(master, manifest.file_uid, manifest.wrapped_key or "")


def read_chunk(
    adapter: StorageAdapter,
    chunk: ChunkEntry,
    cipher: FileCipher | None,
    retry: RetryPolicy = NO_RETRY,
) -> bytes:
    try:
        blob = call_with_retries(lambda: adapter.get(chunk.storage_ref), retry)
    except ObjectNotFoundError as exc:
        raise ChunkMissingError(f"Chunk {chunk.sequence} is missing") from exc
    data = cipher.decrypt(chunk.sequence, blob) if cipher else blob
    if len(data) != chunk.length:
        raise ChunkCorruptError(f"Chunk {chunk.sequence} is {len(data)} bytes, expected {chunk.length}")
    if sha256_bytes(data) != chunk.sha256:
        raise ChunkCorruptError(f"Chunk {chunk.sequence} SHA-256 mismatch")
    return data
