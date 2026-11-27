"""SHA-256 helpers and integrity error types."""

from __future__ import annotations

import hashlib
from pathlib import Path

HASH_READ_BYTES = 1024 * 1024


class IntegrityError(Exception):
    """Stored or restored data does not match what the manifest promises."""


class ManifestError(IntegrityError):
    """The manifest is malformed or internally inconsistent."""


class ChunkMissingError(IntegrityError):
    """A chunk listed in the manifest cannot be found in storage."""


class ChunkCorruptError(IntegrityError):
    """A chunk's length or SHA-256 does not match the manifest."""


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sha256_file(path: Path | str, read_bytes: int = HASH_READ_BYTES) -> str:
    """Hash a file in bounded reads, never loading it whole."""
    h = hashlib.sha256()
    with open(path, "rb") as f:
        while block := f.read(read_bytes):
            h.update(block)
    return h.hexdigest()


def is_sha256_hex(value: object) -> bool:
    return (
        isinstance(value, str)
        and len(value) == 64
        and all(c in "0123456789abcdef" for c in value)
    )
