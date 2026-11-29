"""FastAPI app for the local SharD test build.

Listens on 127.0.0.1 only. Every /api request must carry the per-launch
access token (header ``X-SharD-Token``, or ``?t=`` for <img>/<video> tags), so
other programs and web pages on the PC cannot use the API. No CORS headers
are sent, so browsers block cross-origin calls.
"""

from __future__ import annotations

import hmac
import mimetypes
from pathlib import Path

from fastapi import FastAPI, Request
from fastapi.responses import FileResponse, JSONResponse
from fastapi.staticfiles import StaticFiles

from app.api.activity import build_activity_router
from app.api.auth import build_auth_router
from app.api.files import build_router
from app.api.peer import build_peer_router
from app.api.photos import build_photos_router
from app.api.sync import build_sync_router
from app.api.security import build_security_router
from app.api.settings import build_settings_router
from app.api.sharing import build_sharing_router
from app.api.updates import build_updates_router
from app.core.app_state import AppState, LibraryProxy, NotSignedInError
from app.core.discord_oauth import OAuthError
from app.services.library import Library

TOKEN_HEADER = "X-SharD-Token"

# Windows' registry can map .mjs to text/plain; module scripts (the pdf.js
# worker) refuse to load with that type.
mimetypes.add_type("text/javascript", ".mjs")


def create_app(
    library: Library | None,
    token: str,
    max_upload_bytes: int,
    frontend_dir: Path | None = None,
    config_path: Path | None = None,
    state: AppState | None = None,
    updater=None,
    desktop_open_dir: Path | None = None,
) -> FastAPI:
    """With ``state`` (the desktop app), routes act on whoever is signed in
    with Discord; without it (tests), on the given ``library``."""
    if len(token) < 16:
        raise ValueError("token too short")
    app = FastAPI(title="SharD", docs_url=None, redoc_url=None, openapi_url=None)

    @app.exception_handler(NotSignedInError)
    async def not_signed_in(_request: Request, _exc: NotSignedInError):
        return JSONResponse({"detail": "Sign in with Discord first", "code": "signed_out"}, status_code=401)

    @app.exception_handler(OAuthError)
    async def oauth_failed(_request: Request, exc: OAuthError):
        return JSONResponse({"detail": str(exc), "code": "oauth"}, status_code=401)

    if state is not None:
        library = LibraryProxy(state)  # type: ignore[assignment]
        app.include_router(build_auth_router(state))

    @app.middleware("http")
    async def require_token(request: Request, call_next):
        if request.url.path.startswith("/api/"):
            given = request.headers.get(TOKEN_HEADER) or request.query_params.get("t") or ""
            if not hmac.compare_digest(given.encode(), token.encode()):
                return JSONResponse({"detail": "Unauthorized"}, status_code=401)
        response = await call_next(request)
        response.headers["X-Content-Type-Options"] = "nosniff"
        response.headers["Referrer-Policy"] = "no-referrer"
        return response

    app.include_router(build_router(library, max_upload_bytes))
    app.include_router(build_photos_router(library))
    app.include_router(build_sync_router(library))
    app.include_router(build_peer_router(library))
    app.include_router(build_activity_router(library))
    app.include_router(build_security_router(library))
    owner = (lambda: (state.user or {}).get("display_name") or (state.user or {}).get("username") or "") if state else None
    app.include_router(build_sharing_router(library, owner))
    if updater is None:
        from app.services.updates import Updater

        updater = Updater()
    pause = (lambda: getattr(state.library, "close", lambda: None)()) if state else None
    app.include_router(build_updates_router(updater, pause))
    if state is not None:
        app.include_router(build_settings_router(library, state.config_path))
    elif config_path is not None:
        app.include_router(build_settings_router(library, config_path))

    if desktop_open_dir is not None:  # the desktop window's save/open buttons
        from app.api.desktop import build_desktop_router

        app.include_router(build_desktop_router(library, desktop_open_dir))

    if frontend_dir is not None and (frontend_dir / "index.html").is_file():
        app.mount("/assets", StaticFiles(directory=frontend_dir / "assets"), name="assets")

        @app.get("/{path:path}", include_in_schema=False)
        def spa(path: str):
            candidate = (frontend_dir / path).resolve()
            if path and candidate.is_file() and frontend_dir.resolve() in candidate.parents:
                return FileResponse(candidate)
            return FileResponse(frontend_dir / "index.html")

    return app
