"""Photos routes: albums and duplicate detection."""

from __future__ import annotations

import re

from fastapi import APIRouter, HTTPException, Query
from pydantic import BaseModel, Field

from app.services.albums import UnknownAlbumError
from app.services.library import Library
from app.services.manifest_store import UnknownFileError

_ID = re.compile(r"^[0-9a-f]{32}$")


class AlbumIn(BaseModel):
    name: str = Field(min_length=1, max_length=200)
    files: list[str] = Field(default_factory=list, max_length=20000)


class AlbumPatch(BaseModel):
    name: str = Field(min_length=1, max_length=200)


class AlbumFiles(BaseModel):
    add: list[str] = Field(default_factory=list, max_length=20000)
    remove: list[str] = Field(default_factory=list, max_length=20000)


def build_photos_router(library: Library) -> APIRouter:
    router = APIRouter(prefix="/api")

    def _call(fn, *args):
        for group in args:
            if isinstance(group, list) and any(not isinstance(i, str) or not _ID.fullmatch(i) for i in group):
                raise HTTPException(400, "Bad id")
        try:
            return fn(*args)
        except UnknownAlbumError:
            raise HTTPException(404, "Album not found") from None
        except UnknownFileError:
            raise HTTPException(404, "File not found") from None
        except ValueError as exc:
            raise HTTPException(400, str(exc)) from None

    @router.get("/albums")
    def albums():
        return library.album_list()

    @router.post("/albums", status_code=201)
    def create_album(body: AlbumIn):
        return _call(library.create_album, body.name, body.files)

    @router.get("/albums/{album_id}")
    def album(album_id: str):
        return _call(library.album, album_id)

    @router.patch("/albums/{album_id}")
    def rename_album(album_id: str, body: AlbumPatch):
        return _call(library.rename_album, album_id, body.name)

    @router.delete("/albums/{album_id}", status_code=204)
    def delete_album(album_id: str):
        """The album only; the photos in it stay."""
        _call(library.delete_album, album_id)

    @router.post("/albums/{album_id}/files")
    def album_files(album_id: str, body: AlbumFiles):
        return _call(library.album_files, album_id, body.add, body.remove)

    @router.get("/duplicates")
    def duplicates(media: bool = Query(True, description="only photos and videos")):
        return library.duplicates({"image", "video"} if media else None)

    return router
