"""File manifest: the ordered list of chunks that rebuild one file.

A manifest is what makes stored chunks usable. Phase 1 keeps it as a plain
object with JSON round-tripping; the database stores it from Phase 3 on.
"""

from __future__ import annotations

import json
from dataclasses import asdict, dataclass, field

from app.services.folders import valid_folder_id
from app.services.integrity import ManifestError, is_sha256_hex

MANIFEST_VERSION = 1
ENCRYPTION_NONE = "none"
ENCRYPTION_AES_GCM = "aes-256-gcm-v1"


def expected_chunk_count(size_bytes: int, chunk_size: int) -> int:
    """Number of chunks for a file; a zero-byte file has none."""
    if size_bytes < 0 or chunk_size <= 0:
        raise ValueError("size_bytes must be >= 0 and chunk_size > 0")
    return -(-size_bytes // chunk_size)


@dataclass(frozen=True)
class ChunkEntry:
    sequence: int
    offset: int
    length: int
    sha256: str
    storage_ref: str


@dataclass
class Manifest:
    original_filename: str
    size_bytes: int
    sha256: str
    chunk_size: int
    provider: str
    chunks: list[ChunkEntry] = field(default_factory=list)
    version: int = MANIFEST_VERSION
    encryption_scheme: str = ENCRYPTION_NONE
    key_ref: str | None = None
    wrapped_key: str | None = None
    file_uid: str = ""
    # file management (not needed to rebuild the file): "" = top level
    folder_id: str = ""
    trashed_at: float | None = None
    starred: bool = False
    # versioning: the id of the current file this is an older copy of ("" = current)
    version_of: str = ""
    taken_at: float | None = None  # photos: EXIF date taken

    def validate(self) -> None:
        """Reject missing, duplicated, reordered or inconsistent entries."""
        if self.version != MANIFEST_VERSION:
            raise ManifestError(f"Unsupported manifest version {self.version!r}")
        if not isinstance(self.size_bytes, int) or self.size_bytes < 0:
            raise ManifestError("size_bytes must be a non-negative integer")
        if not isinstance(self.chunk_size, int) or self.chunk_size <= 0:
            raise ManifestError("chunk_size must be a positive integer")
        if not is_sha256_hex(self.sha256):
            raise ManifestError("sha256 must be 64 lowercase hex characters")
        if self.encryption_scheme not in (ENCRYPTION_NONE, ENCRYPTION_AES_GCM):
            raise ManifestError(f"Unsupported encryption scheme {self.encryption_scheme!r}")
        if self.encryption_scheme == ENCRYPTION_AES_GCM and not (
            self.key_ref and self.wrapped_key and self.file_uid
        ):
            raise ManifestError("Encrypted manifest is missing key_ref, wrapped_key or file_uid")

        if not isinstance(self.folder_id, str) or (self.folder_id and not valid_folder_id(self.folder_id)):
            raise ManifestError("folder_id must be empty or a 32-character hex id")
        if self.trashed_at is not None and not isinstance(self.trashed_at, (int, float)):
            raise ManifestError("trashed_at must be a number or null")
        if self.taken_at is not None and not isinstance(self.taken_at, (int, float)):
            raise ManifestError("taken_at must be a number or null")
        if not isinstance(self.starred, bool):
            raise ManifestError("starred must be true or false")
        if not isinstance(self.version_of, str) or (self.version_of and not valid_folder_id(self.version_of)):
            raise ManifestError("version_of must be empty or a 32-character hex id")

        expected = expected_chunk_count(self.size_bytes, self.chunk_size)
        if len(self.chunks) != expected:
            raise ManifestError(f"Expected {expected} chunks, manifest lists {len(self.chunks)}")

        offset = 0
        for index, chunk in enumerate(self.chunks):
            if chunk.sequence != index:
                raise ManifestError(
                    f"Chunk at position {index} has sequence {chunk.sequence!r} "
                    "(missing, duplicated or out of order)"
                )
            if chunk.offset != offset:
                raise ManifestError(f"Chunk {index} offset {chunk.offset} != expected {offset}")
            if not isinstance(chunk.length, int) or not 0 < chunk.length <= self.chunk_size:
                raise ManifestError(f"Chunk {index} has invalid length {chunk.length!r}")
            is_last = index == len(self.chunks) - 1
            if not is_last and chunk.length != self.chunk_size:
                raise ManifestError(f"Non-final chunk {index} is shorter than chunk_size")
            if not is_sha256_hex(chunk.sha256):
                raise ManifestError(f"Chunk {index} has invalid sha256")
            if not isinstance(chunk.storage_ref, str) or not chunk.storage_ref:
                raise ManifestError(f"Chunk {index} has no storage reference")
            offset += chunk.length

        if offset != self.size_bytes:
            raise ManifestError(f"Chunk lengths sum to {offset}, expected {self.size_bytes}")

    @property
    def encrypted(self) -> bool:
        return self.encryption_scheme == ENCRYPTION_AES_GCM

    def to_json(self) -> str:
        return json.dumps(asdict(self), indent=2)

    @classmethod
    def from_json(cls, text: str) -> "Manifest":
        try:
            raw = json.loads(text)
            chunks = [ChunkEntry(**c) for c in raw.pop("chunks")]
            manifest = cls(chunks=chunks, **raw)
        except (ValueError, TypeError, KeyError, AttributeError) as exc:
            raise ManifestError(f"Malformed manifest: {exc}") from exc
        manifest.validate()
        return manifest
