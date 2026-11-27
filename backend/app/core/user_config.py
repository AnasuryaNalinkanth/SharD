"""Per-install settings saved by the app (storage provider, the user's own bot).

Stored as JSON in the app's data folder on the user's PC
(%LOCALAPPDATA%\\SharD\\config.json for the .exe). The bot token is the
user's own and never leaves this file except in requests to discord.com.
"""

from __future__ import annotations

import json
import os
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from app.core.config import Settings


@dataclass
class UserConfig:
    storage_provider: str = "local"
    discord_bot_token: str = field(default="", repr=False)
    discord_guild_id: str = ""
    discord_guild_name: str = ""
    discord_channel_id: str = ""
    discord_index_channel_id: str = ""

    @classmethod
    def load(cls, path: Path) -> "UserConfig":
        try:
            raw = json.loads(path.read_text(encoding="utf-8"))
        except (FileNotFoundError, ValueError):
            return cls()
        known = {k: str(v) for k, v in raw.items() if k in cls.__dataclass_fields__}
        return cls(**known)

    def save(self, path: Path) -> None:
        path.parent.mkdir(parents=True, exist_ok=True)
        tmp = path.with_suffix(".tmp")
        tmp.write_text(json.dumps(asdict(self), indent=2), encoding="utf-8")
        os.replace(tmp, path)

    def apply_to_env(self) -> None:
        """Feed these values to Settings.from_env (env vars set by hand win)."""
        complete = bool(self.discord_bot_token and self.discord_channel_id)
        provider = self.storage_provider if self.storage_provider != "discord" or complete else "local"
        os.environ.setdefault("STORAGE_PROVIDER", provider)
        if self.discord_bot_token:
            os.environ.setdefault("DISCORD_BOT_TOKEN", self.discord_bot_token)
        if self.discord_channel_id:
            os.environ.setdefault("DISCORD_STORAGE_CHANNEL_ID", self.discord_channel_id)
        if self.discord_index_channel_id:
            os.environ.setdefault("DISCORD_INDEX_CHANNEL_ID", self.discord_index_channel_id)

    def settings_for(self, base: "Settings", root: Path) -> "Settings":
        """Settings for one user's library under ``root``. Unlike apply_to_env
        this changes no process state, so a second user signing in on the same
        launch gets their own bot, not the first user's."""
        from dataclasses import replace

        complete = bool(self.discord_bot_token and self.discord_channel_id)
        provider = os.environ.get("STORAGE_PROVIDER") or (
            self.storage_provider if self.storage_provider != "discord" or complete else "local"
        )
        return replace(
            base,
            storage_provider=provider,
            storage_root=root / "storage",
            staging_root=root / "staging",
            manifest_root=root / "manifests",
            key_root=root / "keys",
            discord_bot_token=base.discord_bot_token or self.discord_bot_token,
            discord_channel_id=base.discord_channel_id or self.discord_channel_id,
            discord_index_channel_id=base.discord_index_channel_id or self.discord_index_channel_id,
        )

    def public(self) -> dict:
        """What the UI may see: never the token itself."""
        return {
            "provider": self.storage_provider,
            "has_token": bool(self.discord_bot_token),
            "server_id": self.discord_guild_id,
            "server_name": self.discord_guild_name,
            "channel_id": self.discord_channel_id,
        }
