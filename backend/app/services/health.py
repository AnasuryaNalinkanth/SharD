"""Check a stored file's chunks without rebuilding it.

Each chunk is fetched, its length and SHA-256 compared with the manifest, and
then discarded, so memory stays at one chunk and nothing is written to disk.
"""

from __future__ import annotations

from dataclasses import dataclass, field

from app.services.chunk_io import cipher_for, read_chunk
from app.services.encryption import Keyring
from app.services.integrity import ChunkCorruptError, ChunkMissingError
from app.services.manifest import Manifest
from app.services.retry import NO_RETRY, RetryPolicy
from app.storage.base import StorageAdapter, StorageError


@dataclass
class HealthReport:
    chunk_count: int
    missing: list[int] = field(default_factory=list)
    corrupt: list[int] = field(default_factory=list)
    unreadable: list[int] = field(default_factory=list)

    @property
    def ok(self) -> bool:
        return not (self.missing or self.corrupt or self.unreadable)


def scan_file(
    manifest: Manifest,
    adapter: StorageAdapter,
    retry: RetryPolicy = NO_RETRY,
    keyring: Keyring | None = None,
) -> HealthReport:
    manifest.validate()
    cipher = cipher_for(manifest, keyring)
    report = HealthReport(chunk_count=len(manifest.chunks))
    for chunk in manifest.chunks:
        try:
            read_chunk(adapter, chunk, cipher, retry)
        except ChunkMissingError:
            report.missing.append(chunk.sequence)
        except ChunkCorruptError:
            report.corrupt.append(chunk.sequence)
        except StorageError:
            report.unreadable.append(chunk.sequence)
    return report
