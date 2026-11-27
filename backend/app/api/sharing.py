"""Share link routes.

Links I made: ``POST /api/files/{id}/share``, ``POST /api/shares`` (files and
folders), ``GET /api/shares``, ``DELETE /api/shares/{id}`` (revoke).

My SharD ID and people I share with: ``GET /api/sharing/me``,
``GET/POST /api/contacts``, ``DELETE /api/contacts?id=``.

Links I opened: ``POST /api/links/open``, ``GET /api/links``,
``GET /api/links/{id}`` (+ ``/thumbnail``, ``/stream``),
``POST /api/links/{id}/save`` (Add to my SharD), ``DELETE /api/links/{id}``.
"""

from __future__ import annotations

from fastapi import APIRouter, HTTPException, Request
from fastapi.responses import FileResponse, JSONResponse
from pydantic import BaseModel, Field
from starlette.concurrency import run_in_threadpool

from app.api.files import range_response
from app.services.folders import FolderError, UnknownFolderError
from app.services.integrity import IntegrityError
from app.services.library import InsufficientDiskSpaceError
from app.services.manifest_store import UnknownFileError
from app.services.link_keys import LinkLockedError
from app.services.sharing import SharingError
from app.storage.base import StorageError


class LinkIn(BaseModel):
    link: str = Field(min_length=20, max_length=400)
    password: str | None = Field(default=None, max_length=200)


class ShareIn(BaseModel):
    days: int = Field(default=30, ge=1, le=30)
    password: str | None = Field(default=None, max_length=200)
    to: str | None = Field(default=None, max_length=200, description="a SharD ID: only that person can open it")


class ManyIn(ShareIn):
    files: list[str] = Field(default_factory=list, max_length=1000)
    folders: list[str] = Field(default_factory=list, max_length=100)


class ContactIn(BaseModel):
    id: str = Field(min_length=20, max_length=200)
    name: str = Field(default="", max_length=60)


class SaveIn(BaseModel):
    folder_id: str = Field(default="", max_length=32)
    index: int | None = Field(default=None, ge=0, lt=1000, description="just this file of a multi-file link")


def build_sharing_router(library, owner_name=None) -> APIRouter:
    """``owner_name`` gives the signed-in user's Discord name, shown to recipients."""
    router = APIRouter(prefix="/api")

    async def _call(fn, *args):
        try:
            return await run_in_threadpool(fn, *args)
        except LinkLockedError as exc:  # the app asks for the password, or explains
            raise HTTPException(400, str(exc), headers={"X-SharD-Needs": exc.needs}) from None
        except (UnknownFileError, KeyError):
            raise HTTPException(404, "Not found") from None
        except UnknownFolderError:
            raise HTTPException(404, "Folder not found") from None
        except (SharingError, FolderError, InsufficientDiskSpaceError) as exc:
            raise HTTPException(400, str(exc)) from None
        except IntegrityError as exc:
            raise HTTPException(502, f"The shared file failed verification: {exc}") from None
        except StorageError as exc:
            raise HTTPException(502, str(exc)) from None

    # --- links I made ---------------------------------------------------------

    @router.get("/shares")
    async def list_shares():
        await _call(library.sharing.sweep)  # revoke links past 30 days
        return library.sharing.list_shares()

    @router.post("/files/{file_id}/share", status_code=201)
    async def create_share(file_id: str, body: ShareIn | None = None):
        if owner_name is not None:
            library.sharing.owner_name = owner_name
        b = body or ShareIn()
        return await _call(lambda: library.sharing.create(file_id, days=b.days, password=b.password or None,
                                                          to=b.to or None))

    @router.post("/shares", status_code=201)
    async def create_many(body: ManyIn):
        """One link to several files and/or folders (a snapshot of them now)."""
        import re

        if any(not re.fullmatch(r"[0-9a-f]{32}", i) for i in body.files + body.folders):
            raise HTTPException(400, "Bad id")
        if owner_name is not None:
            library.sharing.owner_name = owner_name
        return await _call(lambda: library.sharing.create_many(
            body.files, body.folders, days=body.days, password=body.password or None, to=body.to or None))

    @router.get("/sharing/me")
    def me():
        """My SharD ID: what people paste to share a link only I can open."""
        if owner_name is not None:
            library.sharing.owner_name = owner_name
        return library.sharing.my_id()

    @router.get("/contacts")
    def contacts():
        return library.sharing.contacts()

    @router.post("/contacts", status_code=201)
    async def add_contact(body: ContactIn):
        return await _call(library.sharing.add_contact, body.id, body.name)

    @router.delete("/contacts", status_code=204)
    async def remove_contact(id: str):
        await _call(library.sharing.remove_contact, id)

    @router.delete("/shares/{share_id}", status_code=204)
    async def revoke(share_id: str):
        await _call(library.sharing.revoke, share_id)

    # --- links I opened -------------------------------------------------------

    @router.post("/links/open")
    async def open_link(body: LinkIn):
        return await _call(library.sharing.open_link, body.link, body.password or None)

    @router.get("/links")
    def list_links():
        return library.sharing.list_received()

    @router.get("/links/{link_id}")
    async def get_link(link_id: str):
        return await _call(library.sharing.received, link_id)

    @router.get("/links/{link_id}/thumbnail")
    def link_thumbnail(link_id: str, i: int = 0):
        path = library.sharing.thumbnail_path(link_id, i)
        if not path.is_file():
            raise HTTPException(404, "No thumbnail")
        return FileResponse(path, media_type="image/webp", headers={"Cache-Control": "private, max-age=3600"})

    @router.api_route("/links/{link_id}/stream", methods=["GET", "HEAD"])
    async def link_stream(link_id: str, request: Request, i: int = 0):
        info = await _call(library.sharing.received, link_id)
        if not 0 <= i < info["count"]:
            raise HTTPException(404, "No such file in this link")
        try:
            reader = await _call(library.sharing.reader, link_id, i)
        except HTTPException as exc:
            return JSONResponse({"detail": exc.detail}, status_code=exc.status_code)
        return await range_response(reader, info["files"][i]["mime"], request)

    @router.post("/links/{link_id}/save", status_code=202)
    async def save_link(link_id: str, body: SaveIn | None = None):
        """One file: answers the upload job. Several: {"jobs": [...], "folder_id"}."""
        b = body or SaveIn()
        if b.index is not None:
            return await _call(library.sharing.save_to_library, link_id, b.folder_id, b.index)
        info = await _call(library.sharing.received, link_id)
        if info["count"] == 1:
            return await _call(library.sharing.save_to_library, link_id, b.folder_id)
        return await _call(library.sharing.save_all, link_id, b.folder_id)

    @router.delete("/links/{link_id}", status_code=204)
    async def forget_link(link_id: str):
        await _call(library.sharing.forget_received, link_id)

    return router
