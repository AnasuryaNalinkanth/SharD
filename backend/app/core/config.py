"""Engine settings loaded from environment variables.

Phase 1 only reads the settings the local engine needs. Auth, database and
provider settings arrive in later phases.
"""

from __future__ import annotations

import os
from dataclasses import dataclass, field
from pathlib import Path

BACKEND_DIR = Path(__file__).resolve().parents[2]

DEFAULT_DISCORD_MAX_UPLOAD_BYTES = 20 * 1024 * 1024  # verified 2026-11-27
ENCRYPTION_OVERHEAD_BYTES = 28  # nonce + tag per piece (encryption.OVERHEAD)
# Pieces as large as one Discord attachment can be (fewer uploads, fewer
# rate-limited requests). Older files keep the size they were stored with.
DEFAULT_CHUNK_SIZE_BYTES = DEFAULT_DISCORD_MAX_UPLOAD_BYTES - ENCRYPTION_OVERHEAD_BYTES
DEFAULT_LOCAL_OBJECT_LIMIT_BYTES = 32 * 1024 * 1024
PROVIDERS = ("local", "discord")


class ConfigError(ValueError):
    """Raised when settings are missing or inconsistent."""


def _int_env(name: str, default: int) -> int:
    raw = os.environ.get(name)
    if raw is None or raw.strip() == "":
        return default
    try:
        return int(raw)
    except ValueError as exc:
        raise ConfigError(f"{name} must be an integer, got {raw!r}") from exc


@dataclass(frozen=True)
class Settings:
    storage_provider: str
    storage_root: Path
    staging_root: Path
    local_object_limit_bytes: int
    chunk_size_bytes: int
    manifest_root: Path = BACKEND_DIR / "data" / "manifests"
    discord_bot_token: str = field(default="", repr=False)
    discord_channel_id: str = ""
    discord_index_channel_id: str = ""
    discord_max_upload_bytes: int = DEFAULT_DISCORD_MAX_UPLOAD_BYTES
    encrypt_chunks: bool = True
    key_root: Path | None = None  # default: <manifest_root>/../keys

    @property
    def keyring_root(self) -> Path:
        return self.key_root or self.manifest_root.parent / "keys"

    def __post_init__(self) -> None:
        if self.storage_provider not in PROVIDERS:
            raise ConfigError(
                f"STORAGE_PROVIDER must be one of {PROVIDERS}, got {self.storage_provider!r}"
            )
        if self.storage_provider == "discord":
            if not self.discord_bot_token or not self.discord_channel_id.isdigit():
                raise ConfigError(
                    "STORAGE_PROVIDER=discord needs DISCORD_BOT_TOKEN and a numeric "
                    "DISCORD_STORAGE_CHANNEL_ID"
                )
            if self.chunk_size_bytes > self.discord_max_upload_bytes:
                raise ConfigError("CHUNK_SIZE_BYTES must not exceed DISCORD_MAX_UPLOAD_BYTES")
        if self.local_object_limit_bytes <= 0:
            raise ConfigError("LOCAL_OBJECT_LIMIT_BYTES must be positive")
        if self.chunk_size_bytes <= 0:
            raise ConfigError("CHUNK_SIZE_BYTES must be positive")
        if self.chunk_size_bytes > self.local_object_limit_bytes:
            raise ConfigError(
                "CHUNK_SIZE_BYTES must not exceed LOCAL_OBJECT_LIMIT_BYTES "
                f"({self.chunk_size_bytes} > {self.local_object_limit_bytes})"
            )

    @classmethod
    def from_env(cls) -> "Settings":
        return cls(
            storage_provider=os.environ.get("STORAGE_PROVIDER", "local"),
            storage_root=Path(os.environ.get("STORAGE_ROOT", BACKEND_DIR / "data" / "storage")),
            staging_root=Path(os.environ.get("STAGING_ROOT", BACKEND_DIR / "data" / "staging")),
            local_object_limit_bytes=_int_env(
                "LOCAL_OBJECT_LIMIT_BYTES", DEFAULT_LOCAL_OBJECT_LIMIT_BYTES
            ),
            chunk_size_bytes=_int_env("CHUNK_SIZE_BYTES", DEFAULT_CHUNK_SIZE_BYTES),
            manifest_root=Path(
                os.environ.get("MANIFEST_ROOT", BACKEND_DIR / "data" / "manifests")
            ),
            discord_bot_token=os.environ.get("DISCORD_BOT_TOKEN", "").strip(),
            discord_channel_id=os.environ.get("DISCORD_STORAGE_CHANNEL_ID", "").strip(),
            discord_index_channel_id=os.environ.get("DISCORD_INDEX_CHANNEL_ID", "").strip(),
            discord_max_upload_bytes=_int_env(
                "DISCORD_MAX_UPLOAD_BYTES", DEFAULT_DISCORD_MAX_UPLOAD_BYTES
            ),
            encrypt_chunks=os.environ.get("ENCRYPT_CHUNKS", "1").strip() not in ("0", "false", "no"),
            key_root=Path(os.environ["KEY_ROOT"]) if os.environ.get("KEY_ROOT") else None,
        )
