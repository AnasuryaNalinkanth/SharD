"""Folder sync routes: ``GET/POST /api/sync``, ``PATCH/DELETE /api/sync/{id}``,
``POST /api/sync/{id}/run`` (Sync now), ``GET/PUT /api/sync/state`` (pause
all). See services/folder_sync.py."""

from __future__ import annotations

from fastapi import APIRouter, HTTPException
from pydantic import BaseModel, Field
from starlette.concurrency import run_in_threadpool

from app.services.folder_sync import SyncError


class SyncIn(BaseModel):
    path: str = Field(min_length=1, max_length=1000)


class SyncPatch(BaseModel):
    paused: bool


def build_sync_router(library) -> APIRouter:
    router = APIRouter(prefix="/api")

    def _call(fn, *args):
        try:
            return fn(*args)
        except KeyError:
            raise HTTPException(404, "That folder isn't being synced") from None
        except SyncError as exc:
            raise HTTPException(400, str(exc)) from None

    @router.get("/sync")
    def list_synced():
        return library.sync.list()

    @router.get("/sync/state")
    def state():
        """Whether all of sync is paused (from the tray or the Sync page)."""
        return {"paused": library.sync.paused_all}

    @router.put("/sync/state")
    def set_state(body: SyncPatch):
        library.sync.set_paused_all(body.paused)
        return {"paused": library.sync.paused_all}

    @router.post("/sync", status_code=201)
    def add(body: SyncIn):
        return _call(library.sync.add, body.path)

    @router.patch("/sync/{sync_id}")
    def pause(sync_id: str, body: SyncPatch):
        return _call(library.sync.set_paused, sync_id, body.paused)

    @router.delete("/sync/{sync_id}", status_code=204)
    def remove(sync_id: str):
        """Stop syncing; what is already in SharD stays."""
        _call(library.sync.remove, sync_id)

    @router.post("/sync/{sync_id}/run")
    async def run(sync_id: str):
        """Sync now: scan this folder and queue what changed."""
        _call(library.sync.get, sync_id)
        report = await run_in_threadpool(library.sync.scan, sync_id)
        return {**report, "folder": _call(library.sync.get, sync_id)}

    return router
