"""Direct transfer settings: ``GET /api/peer`` and ``PUT /api/peer``.
See app/peer/service.py."""

from __future__ import annotations

from fastapi import APIRouter
from pydantic import BaseModel
from starlette.concurrency import run_in_threadpool


class PeerIn(BaseModel):
    own: bool | None = None  # between this user's own PCs
    links: bool | None = None  # people who open this user's share links


def build_peer_router(library) -> APIRouter:
    router = APIRouter(prefix="/api")

    @router.get("/peer")
    async def status():
        return await run_in_threadpool(library.peer.status)

    @router.put("/peer")
    async def configure(body: PeerIn):
        out = await run_in_threadpool(library.peer.configure, body.own, body.links)
        changes = []
        if body.own is not None:
            changes.append(("on" if body.own else "off") + " between your PCs")
        if body.links is not None:
            changes.append(("on" if body.links else "off") + " for people you share with")
        if changes:
            library.record("peer_settings", "Turned direct transfers " + " and ".join(changes))
        return out

    return router
