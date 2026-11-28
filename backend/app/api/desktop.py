"""Routes the SharD window calls for its native features (``/api/desktop``).

The window runs in its own small process that only exists while it is open
(see shard_desktop.py), so the parts of its save/open buttons that need the
library happen here: the window shows the native dialog, then asks the
server to start the durable job. Errors come back as
``{"ok": false, "error": ...}``, the shape the page already handles.
"""

from __future__ import annotations

import os
from pathlib import Path

from fastapi import APIRouter
from pydantic import BaseModel, Field

from app.core.app_state import NotSignedInError


class DownloadIn(BaseModel):
    file_id: str = Field(min_length=1, max_length=200)
    dest: str = Field(min_length=1, max_length=2000)


class ZipIn(BaseModel):
    file_ids: list[str] = Field(default_factory=list, max_length=100_000)
    folder_ids: list[str] = Field(default_factory=list, max_length=100_000)
    name: str = Field(default="SharD", max_length=500)
    dest: str | None = Field(default=None, max_length=2000)


class OpenIn(BaseModel):
    file_id: str = Field(min_length=1, max_length=200)


def build_desktop_router(library, open_dir: Path) -> APIRouter:
    router = APIRouter(prefix="/api/desktop")

    def _call(fn):
        try:
            return fn()
        except NotSignedInError:
            return {"ok": False, "error": "Sign in first"}
        except Exception as exc:  # report to the window instead of a 500
            return {"ok": False, "error": str(exc) or type(exc).__name__}

    @router.get("/files/{file_id}/name")
    def file_name(file_id: str):
        return _call(lambda: {"ok": True, "name": library.get(file_id).name})

    @router.post("/download")
    def download(body: DownloadIn):
        """A durable download job: progress, cancel and resume in Transfers."""
        dest = Path(body.dest)
        return _call(lambda: {"ok": True, "path": str(dest), "job": library.transfers.download(body.file_id, dest)})

    @router.post("/zip")
    def zip_job(body: ZipIn):
        """Without ``dest``: check the selection and return the .zip's file
        name (before the save dialog). With it: start the durable job."""
        from app.services.library import clean_filename

        def run():
            items = library.zip_items([str(f) for f in body.file_ids], [str(f) for f in body.folder_ids])
            if not items:
                return {"ok": False, "error": "There is nothing to download in that selection"}
            if body.dest is None:
                filename = clean_filename(str(body.name or "SharD"))
                if not filename.lower().endswith(".zip"):
                    filename += ".zip"
                return {"ok": True, "filename": filename}
            dest = Path(body.dest)
            return {"ok": True, "path": str(dest), "job": library.transfers.zip(items, dest, dest.name)}

        return _call(run)

    @router.post("/open")
    def open_in_app(body: OpenIn):
        """Formats the viewer can't play: rebuild a verified copy in the
        "open" folder of SharD's data folder (deleted after a day) and hand it
        to the PC's default app for that type."""

        def run():
            path = library.copy_for_player(body.file_id, open_dir)
            os.startfile(str(path))  # type: ignore[attr-defined]  # Windows only
            return {"ok": True, "path": str(path)}

        return _call(run)

    return router
