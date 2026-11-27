"""Update routes: ``GET /api/updates`` (check), ``POST /api/updates/install``."""

from __future__ import annotations

from collections.abc import Callable

from fastapi import APIRouter, HTTPException
from starlette.concurrency import run_in_threadpool

from app.services.updates import Updater, UpdateError, restart_into


def build_updates_router(updater: Updater, before_exit: Callable[[], None] | None = None) -> APIRouter:
    """``before_exit`` runs just before SharD restarts into the new version
    (pauses transfers so they resume after the update)."""
    router = APIRouter(prefix="/api/updates")
    if before_exit is not None and updater.restart is restart_into:
        def restart(exe):
            try:
                before_exit()
            finally:
                restart_into(exe)

        updater.restart = restart

    @router.get("")
    async def check(fresh: bool = False):
        try:
            return await run_in_threadpool(updater.check, fresh)
        except UpdateError as exc:
            raise HTTPException(502, str(exc)) from None

    @router.post("/install")
    async def install():
        try:
            return await run_in_threadpool(updater.install)
        except UpdateError as exc:
            raise HTTPException(400, str(exc)) from None
        except OSError as exc:
            raise HTTPException(500, f"The update couldn't be installed: {exc}") from None

    return router
