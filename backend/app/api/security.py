"""Security routes: change the encryption key (see services/rekey.py).

``GET /api/security/key`` status; ``POST /api/security/key/new`` makes a new
key and shows its recovery key; ``DELETE /api/security/key/new`` drops it;
``POST /api/security/key/change`` starts (with the last 4 characters of the
new recovery key); ``POST /api/security/key/resume`` continues after an error.
"""

from __future__ import annotations

from fastapi import APIRouter, HTTPException
from pydantic import BaseModel, Field

from app.services.rekey import KeyChangeError


class ChangeIn(BaseModel):
    confirm: str = Field(min_length=1, max_length=20)
    full: bool = False


def build_security_router(library) -> APIRouter:
    router = APIRouter(prefix="/api/security")

    def _call(fn, *args, **kwargs):
        try:
            return fn(*args, **kwargs)
        except KeyChangeError as exc:
            raise HTTPException(400, str(exc)) from None

    @router.get("/key")
    def status():
        return library.key_change.status()

    @router.post("/key/new")
    def new_key():
        return _call(library.key_change.new_key)

    @router.delete("/key/new", status_code=204)
    def discard():
        _call(library.key_change.discard)

    @router.post("/key/change", status_code=202)
    def change(body: ChangeIn):
        return _call(library.key_change.start, body.confirm, body.full)

    @router.post("/key/resume", status_code=202)
    def resume():
        return _call(library.key_change.resume)

    return router
