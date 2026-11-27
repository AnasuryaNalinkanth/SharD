"""Sign in with Discord routes.

The sign-in page opens in the user's normal browser (real discord.com, their
existing Discord login). Discord redirects back to this app's local
``/auth/callback``, protected by the one-time ``state`` and the PKCE verifier.
"""

from __future__ import annotations

import html

from fastapi import APIRouter, HTTPException, Request
from pydantic import BaseModel, Field
from fastapi.responses import HTMLResponse
from starlette.concurrency import run_in_threadpool

from app.core.app_state import AppState
from app.core.discord_oauth import OAuthError

PAGE = """<!doctype html><html lang="en"><head><meta charset="utf-8"><title>SharD</title>
<meta name="referrer" content="no-referrer">
<style>body{{margin:0;min-height:100vh;display:grid;place-items:center;background:#0D0D12;color:#F4F4F5;
font-family:'Segoe UI',system-ui,sans-serif}}div{{background:#18181F;padding:32px 40px;border-radius:12px;
max-width:420px;text-align:center}}h1{{font-size:20px;margin:0 0 8px}}p{{color:#9494A3;margin:0}}
b{{color:{color}}}</style></head><body><div><h1><b>{title}</b></h1><p>{body}</p></div></body></html>"""


def _page(title: str, body: str, ok: bool) -> HTMLResponse:
    return HTMLResponse(
        PAGE.format(title=html.escape(title), body=html.escape(body),
                    color="#3CCF91" if ok else "#F2626B"),
        status_code=200 if ok else 400,
        headers={"Cache-Control": "no-store"},
    )


class ClientIdIn(BaseModel):
    client_id: str = Field(min_length=1, max_length=40)


def build_auth_router(state: AppState) -> APIRouter:
    router = APIRouter()

    @router.get("/api/auth/me")
    def me():
        return {
            "signed_in": state.user is not None,
            "user": state.public_user(),
            "sign_in_available": state.oauth is not None and not state.oauth_problem,
            "needs_client_id": state.oauth is None,
            "redirect_uri": state.redirect_uri,
            "problem": state.oauth_problem or None,
        }

    @router.post("/api/auth/client-id")
    def set_client_id(body: ClientIdIn):
        try:
            state.set_client_id(body.client_id)
        except ValueError as exc:
            raise HTTPException(400, str(exc)) from None
        return me()

    @router.post("/api/auth/start")
    def start():
        if state.oauth_problem:
            raise HTTPException(503, state.oauth_problem)
        if state.oauth is None:
            raise HTTPException(503, "Enter your Discord application ID first")
        return {"url": state.oauth.start()}

    @router.post("/api/auth/logout", status_code=204)
    def logout():
        state.sign_out()

    @router.get("/auth/callback", include_in_schema=False)
    async def oauth_callback(request: Request):
        q = request.query_params
        if q.get("error"):
            return _page("Sign-in cancelled", "No changes were made. You can close this tab.", False)
        try:
            user = await run_in_threadpool(
                state.complete_sign_in, q.get("code", ""), q.get("state", ""), q.get("iss")
            )
        except (OAuthError, ValueError) as exc:
            return _page("Sign-in failed", f"{exc} Use the SharD window to try again.", False)
        return _page(
            f"Signed in as {user['display_name']}",
            "You can close this tab and go back to SharD.",
            True,
        )

    return router
