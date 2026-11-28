"""Storage settings routes: connect the user's own Discord bot, go local,
show the recovery key, and restore the file list from Discord.

Switching only changes where NEW uploads go. Files already stored keep
working, because each manifest names its provider.
"""

from __future__ import annotations

import os
from collections.abc import Callable
from pathlib import Path

from fastapi import APIRouter, HTTPException
from pydantic import BaseModel, Field
from starlette.concurrency import run_in_threadpool

from app.core.user_config import UserConfig
from app.services.activity import quoted
from app.services.backup import CatalogBackup
from app.services.integrity import sha256_bytes
from app.services.library import Library
from app.services.encryption import MasterKey
from app.storage.base import StorageAdapter, StorageError
from app.storage.discord import (
    INDEX_CHANNEL_NAME,
    STORAGE_CHANNEL_NAME,
    DiscordSetup,
    DiscordStorageAdapter,
)


class TokenIn(BaseModel):
    bot_token: str = Field(min_length=20, max_length=200)


class ConnectIn(TokenIn):
    server_id: str = Field(pattern=r"^\d{1,20}$")
    server_name: str = Field(default="", max_length=100)


class RestoreIn(BaseModel):
    recovery_key: str = Field(default="", max_length=200)


def make_catalog(library: Library, index_adapter: StorageAdapter) -> CatalogBackup:
    store = library.engine.store
    return CatalogBackup(
        index_adapter, store, library.thumbs, library.engine.keyring,
        store.root.parent / "catalog_refs.json", folders=library.folders, albums=library.albums,
        activity=library.activity,
    )


def build_settings_router(
    library: Library,
    config_path: Path | Callable[[], Path],
    make_setup: Callable[[str], DiscordSetup] = DiscordSetup,
    make_adapter: Callable[[str, str], StorageAdapter] = DiscordStorageAdapter,
) -> APIRouter:
    """``config_path`` may be a callable so it follows the signed-in user."""
    router = APIRouter(prefix="/api/settings")
    cfg_path: Callable[[], Path] = config_path if callable(config_path) else (lambda: config_path)

    def _clean(token: str) -> str:
        token = token.strip()
        if token.lower().startswith("bot "):
            token = token[4:].strip()
        return token

    @router.get("/storage")
    def get_storage():
        out = UserConfig.load(cfg_path()).public()
        out["encrypted"] = library.engine.encrypt
        out["backup"] = library.backup.status() if library.backup else None
        return out

    @router.post("/discord/verify")
    def verify(body: TokenIn):
        try:
            info = make_setup(_clean(body.bot_token)).describe()
        except StorageError as exc:
            raise HTTPException(400, str(exc)) from None
        return info

    @router.post("/discord/connect")
    async def connect(body: ConnectIn):
        token = _clean(body.bot_token)

        def work() -> dict:
            setup = make_setup(token)
            storage_ch = setup.ensure_storage_channel(body.server_id, STORAGE_CHANNEL_NAME)
            index_ch = setup.ensure_storage_channel(body.server_id, INDEX_CHANNEL_NAME)
            adapter = make_adapter(token, storage_ch["id"])
            # prove a full round trip before switching anything over
            probe = os.urandom(1024)
            ref = adapter.put(probe)
            try:
                if sha256_bytes(adapter.get(ref)) != sha256_bytes(probe):
                    raise StorageError("Test upload came back different")
            finally:
                adapter.delete(ref)
            return {"storage": storage_ch, "index": index_ch, "adapter": adapter,
                    "index_adapter": make_adapter(token, index_ch["id"])}

        try:
            result = await run_in_threadpool(work)
        except (StorageError, ValueError) as exc:
            raise HTTPException(400, str(exc)) from None

        cfg = UserConfig.load(cfg_path())
        again = cfg.discord_guild_id == body.server_id and bool(cfg.discord_bot_token)
        cfg.storage_provider = "discord"
        cfg.discord_bot_token = token
        cfg.discord_guild_id = body.server_id
        cfg.discord_guild_name = body.server_name
        cfg.discord_channel_id = result["storage"]["id"]
        cfg.discord_index_channel_id = result["index"]["id"]
        cfg.save(cfg_path())
        library.use_primary_adapter(result["adapter"])
        library.backup = make_catalog(library, result["index_adapter"])

        def catch_up():  # same-PC reconnect: pick up entries we have keys for
            restored = library.backup.restore()
            library.backup.sync()
            return restored

        server = quoted(body.server_name or body.server_id)
        if again:
            library.record("bot_reconnected", f"Reconnected your Discord bot to {server}", server_id=body.server_id)
        else:
            library.record("bot_connected", f"Connected your Discord bot to {server}", server_id=body.server_id)
        try:
            restored = await run_in_threadpool(catch_up)
        except StorageError:
            restored = None
        return {
            **cfg.public(),
            "channel_name": result["storage"]["name"],
            # channels that existed before and are still visible to everyone
            "not_private": [ch["name"] for ch in (result["storage"], result["index"])
                            if not ch.get("private")],
            "restored": restored.restored if restored else 0,
        }

    @router.get("/discord/permissions")
    async def bot_permissions():
        """Whether the connected bot must be re-added to the server (for
        example after an update that needs a new permission)."""
        cfg = UserConfig.load(cfg_path())
        if cfg.storage_provider != "discord" or not (cfg.discord_bot_token and cfg.discord_guild_id):
            return {"configured": False}
        try:
            result = await run_in_threadpool(make_setup(cfg.discord_bot_token).permission_check, cfg.discord_guild_id)
        except (StorageError, ValueError) as exc:
            raise HTTPException(502, str(exc)) from None
        return {"configured": True, "server_name": cfg.discord_guild_name, **result}

    @router.post("/storage/local")
    def use_local():
        cfg = UserConfig.load(cfg_path())
        cfg.storage_provider = "local"
        cfg.save(cfg_path())
        library.use_primary_adapter(library.engine.adapters["local"])
        return cfg.public()

    @router.get("/recovery-key")
    def recovery_key():
        kr = library.engine.keyring
        if kr is None:
            raise HTTPException(404, "Encryption is not configured")
        library.record("recovery_key_viewed", "Showed your recovery key on screen")
        return {"recovery_key": kr.primary.recovery_key(), "key_id": kr.primary.key_id}

    @router.post("/restore")
    async def restore(body: RestoreIn):
        if library.backup is None:
            raise HTTPException(400, "Connect your Discord bot first")
        if body.recovery_key.strip():
            try:
                key = MasterKey.from_recovery_key(body.recovery_key)
            except ValueError as exc:
                raise HTTPException(400, str(exc)) from None
            known = any(k.key_id == key.key_id for k in library.engine.keyring.all())
            library.engine.keyring.add(key)
            if not known:
                library.record("recovery_key_added", "Added a recovery key to this PC", key_id=key.key_id)
        try:
            r = await run_in_threadpool(library.backup.restore)
        except StorageError as exc:
            raise HTTPException(400, str(exc)) from None
        if r.restored or r.activity:
            library.record("library_restored",
                           f"Restored the file list from Discord: {r.restored} file{'s' if r.restored != 1 else ''} brought back",
                           restored=r.restored, no_key=r.no_key, unreadable=r.unreadable)
        return {"restored": r.restored, "already_here": r.already_here,
                "no_key": r.no_key, "unreadable": r.unreadable, "folders": r.folders,
                "albums": r.albums}

    return router
