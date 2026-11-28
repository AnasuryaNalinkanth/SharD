"""File routes for the local app: upload, list/search, thumbnail, content,
stream, rename/move, trash and folders.

Uploads are the raw file bytes as the request body (``?name=`` carries the
filename), streamed to staging in bounded writes, then split by the engine.
"""

from __future__ import annotations

import io
import os
import tempfile
from datetime import datetime, timezone
from pathlib import Path

from fastapi import APIRouter, HTTPException, Query, Request
from fastapi.responses import FileResponse, JSONResponse, Response, StreamingResponse
from pydantic import BaseModel, Field
from starlette.background import BackgroundTask
from starlette.concurrency import run_in_threadpool

from app.core.app_state import NotSignedInError
from app.services.activity import human_size, quoted
from app.services.folders import FolderError, UnknownFolderError
from app.services.integrity import IntegrityError
from app.services.library import InsufficientDiskSpaceError, Library, clean_filename
from app.services.manifest_store import UnknownFileError
from app.services.streaming import RangeNotSatisfiable, parse_range
from app.services.transfers import TransferNotFound
from app.storage.base import StorageError

MAX_THUMBNAIL_UPLOAD = 5 * 1024 * 1024

# Types the viewer may show inline. Anything else (HTML, SVG, scripts...) is
# served as plain bytes, so a stored file can never run as a page of the app.
_INLINE_PREFIXES = ("video/", "audio/")
_INLINE_TYPES = {
    "application/pdf", "text/plain", "text/csv", "image/png", "image/jpeg",
    "image/gif", "image/webp", "image/bmp", "image/avif", "image/x-icon",
}


class FilePatch(BaseModel):
    name: str | None = Field(default=None, min_length=1, max_length=1024)
    folder_id: str | None = Field(default=None, max_length=32)


class StarIn(BaseModel):
    starred: bool = True


_ID = r"^[0-9a-f]{32}$"


class BulkIn(BaseModel):
    """One action on many items: trash, restore, delete (for good), move, star, unstar."""
    action: str = Field(pattern="^(trash|restore|delete|move|star|unstar)$")
    files: list[str] = Field(default_factory=list, max_length=5000)
    folders: list[str] = Field(default_factory=list, max_length=5000)
    folder_id: str = Field(default="", max_length=32)  # move: where to ("" = top level)


class FolderIn(BaseModel):
    name: str = Field(min_length=1, max_length=1024)
    parent: str = Field(default="", max_length=32)


class FolderPatch(BaseModel):
    name: str | None = Field(default=None, min_length=1, max_length=1024)
    parent: str | None = Field(default=None, max_length=32)


# bulk actions written to the activity log: action -> (type, text)
BULK_LOGGED = {
    "trash": ("trash", "Moved {} to the trash"),
    "restore": ("restore", "Restored {} from the trash"),
    "delete": ("delete", "Deleted {} for good"),
}

KINDS = {"image", "video", "audio", "document", "archive", "file"}


def _when(value: str | None, end: bool) -> datetime | None:
    """``2026-11-27`` (a whole day, UTC) or a full ISO time."""
    if not value:
        return None
    try:
        if len(value) == 10:
            d = datetime.fromisoformat(value).replace(tzinfo=timezone.utc)
            return d.replace(hour=23, minute=59, second=59, microsecond=999999) if end else d
        d = datetime.fromisoformat(value.replace("Z", "+00:00"))
        return d if d.tzinfo else d.replace(tzinfo=timezone.utc)
    except ValueError:
        raise HTTPException(400, f"Not a date: {value!r}") from None


def safe_inline_type(mime: str) -> str:
    if mime in _INLINE_TYPES or mime.startswith(_INLINE_PREFIXES):
        return mime
    return "application/octet-stream"


async def range_response(reader, mime: str, request: Request):
    """Answer a GET/HEAD for ``reader``'s bytes, honouring a single Range."""
    size = reader.size
    headers = {
        "Accept-Ranges": "bytes",
        "Cache-Control": "no-store",
        "Content-Disposition": "inline",
    }
    media_type = safe_inline_type(mime)
    try:
        rng = parse_range(request.headers.get("range"), size)
    except RangeNotSatisfiable:
        return Response(status_code=416, headers={**headers, "Content-Range": f"bytes */{size}"})
    start, end = rng if rng else (0, size - 1)
    status = 206 if rng else 200
    if rng:
        headers["Content-Range"] = f"bytes {start}-{end}/{size}"
    headers["Content-Length"] = str(max(0, end - start + 1))
    if request.method == "HEAD" or size == 0:
        return Response(status_code=status, headers=headers, media_type=media_type)
    # fetch the first piece now, so a failure is a proper error, not a cut stream
    try:
        first = await run_in_threadpool(reader.piece, reader.first_piece_index(start))
    except IntegrityError as exc:
        return JSONResponse({"detail": f"File failed verification: {exc}"}, status_code=500)
    except StorageError as exc:
        raise HTTPException(502, str(exc)) from None
    return StreamingResponse(
        reader.iter_range(start, end, first), status_code=status, headers=headers, media_type=media_type
    )


def build_router(library: Library, max_upload_bytes: int) -> APIRouter:
    router = APIRouter(prefix="/api")

    def _lookup(file_id: str):
        try:
            return library.get(file_id)
        except (UnknownFileError, ValueError):
            raise HTTPException(404, "File not found") from None

    def _current(file_id: str):
        """A file as it is now; an older version can't be renamed, moved, starred..."""
        info = _lookup(file_id)
        if info.version_of:
            raise HTTPException(400, "That is an older version. Restore it first.")
        return info

    def _folders(fn, *args, **kwargs):
        try:
            return fn(*args, **kwargs)
        except UnknownFolderError:
            raise HTTPException(404, "Folder not found") from None
        except FolderError as exc:
            raise HTTPException(400, str(exc)) from None

    @router.get("/health")
    def health():
        try:
            provider = library.engine.adapter.capabilities.name
        except NotSignedInError:  # the server is up; nobody is signed in yet
            provider = None
        return {"ok": True, "provider": provider}

    @router.get("/storage/status")
    def storage_status():
        adapter = library.engine.adapter
        return {"provider": adapter.capabilities.name, "reachable": adapter.health_check()}

    @router.get("/files")
    def list_files(
        folder: str | None = Query(None, max_length=32, description='"root" or a folder id; leave out for everywhere'),
        recursive: bool = False,
        q: str = Query("", max_length=200),
        kind: str = Query("", max_length=100, description="comma list: image,video,audio,document,archive,file"),
        since: str | None = Query(None, max_length=40),
        until: str | None = Query(None, max_length=40),
        trash: bool = False,
        starred: bool = False,
    ):
        kinds = {k for k in kind.split(",") if k} or None
        if kinds and not kinds <= KINDS:
            raise HTTPException(400, "Unknown file type")
        where = "" if folder == "root" else folder
        found = _folders(library.search, folder=where, recursive=recursive, q=q, kinds=kinds,
                         since=_when(since, False), until=_when(until, True), trash=trash,
                         starred=starred)
        return [f.to_dict() for f in found]

    @router.patch("/files/{file_id}")
    def patch_file(file_id: str, body: FilePatch):
        """Rename and/or move (``folder_id`` "" = top level)."""
        _current(file_id)
        info = None
        if body.folder_id is not None:
            info = _folders(library.move, file_id, body.folder_id)
        if body.name is not None:
            info = library.rename(file_id, body.name)
        return (info or library.get(file_id)).to_dict()

    @router.post("/files/{file_id}/trash")
    def trash_file(file_id: str):
        _current(file_id)
        info = library.trash(file_id)
        library.record("trash", f"Moved {quoted(info.name)} to the trash", files=[file_id])
        return info.to_dict()

    @router.post("/files/{file_id}/restore")
    def restore_file(file_id: str):
        _current(file_id)
        info = library.restore(file_id)
        library.record("restore", f"Restored {quoted(info.name)} from the trash", files=[file_id])
        return info.to_dict()

    @router.post("/files/{file_id}/star")
    def star_file(file_id: str, body: StarIn):
        _current(file_id)
        return library.set_starred(file_id, body.starred).to_dict()

    @router.post("/files/{file_id}/opened", status_code=204)
    def opened(file_id: str):
        """The viewer opened this file (for Recents)."""
        _lookup(file_id)
        library.mark_opened(file_id)

    @router.get("/recent")
    def recent():
        return library.recent()

    @router.get("/storage/usage")
    def usage():
        return library.usage()

    @router.get("/files/{file_id}/versions")
    def versions(file_id: str):
        """Older copies kept when a file of the same name was uploaded again."""
        _current(file_id)
        return [v.to_dict() for v in library.versions(file_id)]

    @router.post("/versions/{version_id}/restore")
    def restore_version(version_id: str):
        """Make an older copy current again; the current one becomes a version."""
        _lookup(version_id)
        return library.restore_version(version_id).to_dict()

    @router.post("/bulk")
    def bulk(body: BulkIn):
        """The same action on every selected file and folder. Each item is
        done on its own: one failure doesn't stop the rest."""
        import re

        ids = body.files + body.folders
        if any(not re.fullmatch(_ID, i) for i in ids):
            raise HTTPException(400, "Bad id")
        if body.action in ("star", "unstar") and body.folders:
            raise HTTPException(400, "Only files can be starred")
        if body.action == "move":
            _folders(library.check_upload_folder, body.folder_id)
        file_fn = {
            "trash": library.trash, "restore": library.restore, "delete": library.delete,
            "move": lambda f: library.move(f, body.folder_id),
            "star": lambda f: library.set_starred(f, True), "unstar": lambda f: library.set_starred(f, False),
        }[body.action]
        folder_fn = {
            "trash": library.trash_folder, "restore": library.restore_folder, "delete": library.delete_folder,
            "move": lambda f: library.update_folder(f, None, body.folder_id),
        }.get(body.action)
        what = library.describe_files(body.files, body.folders) if body.action in BULK_LOGGED else ""
        done, failed = 0, []
        with library.deferred_backups():
            for kind, items, fn in (("folder", body.folders, folder_fn), ("file", body.files, file_fn)):
                for item in items:
                    try:
                        if kind == "file" and library.engine.store.load(item).version_of:
                            raise ValueError("That is an older version")
                        fn(item)
                        done += 1
                    except (UnknownFileError, UnknownFolderError):
                        if body.action == "delete":  # went with a folder deleted just before
                            done += 1
                        else:
                            failed.append({"id": item, "error": "Not found"})
                    except Exception as exc:  # e.g. storage unreachable, folder loop
                        failed.append({"id": item, "error": str(exc) or type(exc).__name__})
        if done and body.action in BULK_LOGGED:
            type_, verb = BULK_LOGGED[body.action]
            note = f" ({len(failed)} couldn't be changed)" if failed else ""
            library.record(type_, verb.format(what) + note, files=body.files[:50], folders=body.folders[:50])
        return {"done": done, "failed": failed}

    @router.post("/trash/empty")
    def empty_trash():
        result = library.empty_trash()
        if result["files_deleted"] or result["folders_deleted"]:
            n = result["files_deleted"]
            library.record("empty_trash", f"Emptied the trash: {n} file{'s' if n != 1 else ''} deleted for good",
                           **result)
        return result

    @router.get("/folders")
    def list_folders():
        return library.folder_list()

    @router.post("/folders", status_code=201)
    def create_folder(body: FolderIn):
        return _folders(library.create_folder, body.name, body.parent)

    @router.patch("/folders/{folder_id}")
    def patch_folder(folder_id: str, body: FolderPatch):
        return _folders(library.update_folder, folder_id, body.name, body.parent)

    @router.post("/folders/{folder_id}/trash")
    def trash_folder(folder_id: str):
        out = _folders(library.trash_folder, folder_id)
        library.record("trash", f"Moved the folder {quoted(out['name'])} to the trash", folders=[folder_id])
        return out

    @router.post("/folders/{folder_id}/restore")
    def restore_folder(folder_id: str):
        out = _folders(library.restore_folder, folder_id)
        library.record("restore", f"Restored the folder {quoted(out['name'])} from the trash", folders=[folder_id])
        return out

    @router.delete("/folders/{folder_id}")
    def delete_folder(folder_id: str):
        """For good: the folder, its subfolders and every file in them."""
        what = library.describe_files([], [folder_id])
        result = _folders(library.delete_folder, folder_id)
        library.record("delete", f"Deleted the folder {what} and the {result['files_deleted']} files in it for good",
                       folders=[folder_id])
        return result

    async def _receive(request: Request, path: Path) -> int:
        received = 0
        with open(path, "wb") as out:
            async for block in request.stream():
                received += len(block)
                if received > max_upload_bytes:
                    raise HTTPException(413, "File is larger than the upload limit")
                out.write(block)
        return received

    @router.post("/files", status_code=201)
    async def upload(
        request: Request,
        name: str = Query(..., min_length=1, max_length=1024),
        background: bool = False,
        folder: str = Query("", max_length=32),
    ):
        """``background=1`` (the app): answer 202 with a durable transfer job
        as soon as the bytes are received; the job stores the file, survives a
        restart and can be cancelled. Otherwise wait and answer 201 with the file."""
        declared = request.headers.get("content-length")
        if declared and declared.isdigit():
            if int(declared) > max_upload_bytes:
                raise HTTPException(413, "File is larger than the upload limit")
            try:
                library.check_disk_space(int(declared))
            except InsufficientDiskSpaceError as exc:
                raise HTTPException(507, str(exc)) from None
        _folders(library.check_upload_folder, folder)

        if background:
            transfers = library.transfers
            job_id, tmp = transfers.new_upload_path()
            try:
                size = await _receive(request, tmp)
                job = await run_in_threadpool(transfers.upload, job_id, tmp, clean_filename(name), size, folder)
            finally:
                tmp.unlink(missing_ok=True)  # renamed away on success
            return JSONResponse(job, status_code=202)

        fd, tmp_name = tempfile.mkstemp(prefix=".upload-", suffix=".part", dir=library.engine.staging_root)
        os.close(fd)
        tmp = Path(tmp_name)
        try:
            await _receive(request, tmp)
            info = await run_in_threadpool(library.add, tmp, name, folder)
            library.record("upload", f"Uploaded {quoted(info.name)} ({human_size(info.size)})", files=[info.id])
            return info.to_dict()
        except IntegrityError as exc:
            raise HTTPException(500, f"Upload failed verification: {exc}") from None
        finally:
            tmp.unlink(missing_ok=True)

    # --- durable transfers (see services/transfers.py) ------------------------

    def _job(fn, job_id: str):
        try:
            return fn(job_id)
        except TransferNotFound:
            raise HTTPException(404, "Transfer not found") from None
        except StorageError as exc:
            raise HTTPException(409, str(exc)) from None

    @router.get("/transfers")
    def list_transfers():
        return library.transfers.list()

    @router.post("/transfers/clear", status_code=204)
    def clear_transfers():
        library.transfers.clear_finished()

    @router.post("/transfers/{job_id}/cancel")
    def cancel_transfer(job_id: str):
        return _job(library.transfers.cancel, job_id)

    @router.post("/transfers/{job_id}/retry")
    def retry_transfer(job_id: str):
        return _job(library.transfers.retry_job, job_id)

    @router.get("/files/{file_id}")
    def get_file(file_id: str):
        return _lookup(file_id).to_dict()

    @router.get("/files/{file_id}/thumbnail")
    def thumbnail(file_id: str):
        info = _lookup(file_id)
        if not info.has_thumbnail:
            raise HTTPException(404, "No thumbnail")
        return FileResponse(
            library.thumbs.path(file_id),
            media_type="image/webp",
            headers={"Cache-Control": "private, max-age=31536000, immutable"},
        )

    @router.get("/files/{file_id}/content")
    def content(file_id: str, download: bool = False):
        """Rebuild and verify the full file, then stream it and delete the copy."""
        info = _lookup(file_id)
        fd, tmp_name = tempfile.mkstemp(prefix=".serve-", suffix=".part", dir=library.engine.staging_root)
        os.close(fd)
        tmp = Path(tmp_name)
        try:
            library.restore_to(file_id, tmp, overwrite=True)
        except IntegrityError as exc:
            tmp.unlink(missing_ok=True)
            return JSONResponse({"detail": f"File failed verification: {exc}"}, status_code=500)
        except BaseException:
            tmp.unlink(missing_ok=True)
            raise
        if download:
            library.record("download", f"Downloaded {quoted(info.name)} ({human_size(info.size)})", files=[file_id])
        return FileResponse(
            tmp,
            media_type=info.mime if download else safe_inline_type(info.mime),
            filename=info.name,
            content_disposition_type="attachment" if download else "inline",
            background=BackgroundTask(tmp.unlink, missing_ok=True),
        )

    @router.put("/files/{file_id}/thumbnail", status_code=204)
    async def put_thumbnail(file_id: str, request: Request):
        """The viewer sends a frame it rendered (video frame, PDF first page);
        the backend re-encodes it into the normal small WebP thumbnail."""
        info = _lookup(file_id)
        if info.kind not in ("video", "document"):
            raise HTTPException(400, "Only videos and documents take a viewer-made thumbnail")
        body = bytearray()
        async for block in request.stream():
            body += block
            if len(body) > MAX_THUMBNAIL_UPLOAD:
                raise HTTPException(413, "Thumbnail image is too large")
        if not await run_in_threadpool(library.set_thumbnail, file_id, io.BytesIO(bytes(body))):
            raise HTTPException(400, "Not a usable image")

    @router.api_route("/files/{file_id}/stream", methods=["GET", "HEAD"])
    async def stream(file_id: str, request: Request):
        """Serve the file, or the byte range asked for, fetching and checking
        only the pieces it covers (video/audio seeking, PDF viewer)."""
        info = _lookup(file_id)
        try:
            reader = library.reader(file_id)
        except IntegrityError as exc:
            return JSONResponse({"detail": f"File failed verification: {exc}"}, status_code=500)
        except StorageError as exc:
            raise HTTPException(502, str(exc)) from None
        if info.kind in ("video", "audio"):
            try:
                rng = parse_range(request.headers.get("range"), reader.size)
            except RangeNotSatisfiable:
                rng = None
            reader.warm(rng[0] if rng else 0)
        return await range_response(reader, info.mime, request)

    @router.get("/files/{file_id}/check")
    def check(file_id: str):
        _lookup(file_id)
        r = library.engine.check_file(file_id)
        return {"ok": r.ok, "chunks": r.chunk_count, "missing": r.missing,
                "corrupt": r.corrupt, "unreadable": r.unreadable}

    @router.delete("/files/{file_id}", status_code=204)
    def delete(file_id: str):
        """For good (pieces too). The app's Delete moves to the trash instead."""
        info = _lookup(file_id)
        library.delete(file_id)
        library.record("delete", f"Deleted {quoted(info.name)} for good", files=[file_id])

    return router
