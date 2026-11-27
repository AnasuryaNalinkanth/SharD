"""Sign in with Discord: official OAuth2 authorization-code flow with PKCE.

The .exe is a public client, so it carries only an application's client ID
(public by design), never a client secret. PKCE (S256) lets the code exchange
work without a secret: Discord's token endpoint accepts auth method ``none``
when the request includes an S256 ``code_verifier``
(discord.com/.well-known/openid-configuration, checked 2026-11-27).

Scope: ``identify`` only, which tells SharD who the user is. SharD uses it once
to read the profile, then revokes the access token and keeps nothing but the
profile; the app's own session is a local file. This never sees the user's
password or account token and cannot read messages or post as the user.
"""

from __future__ import annotations

import base64
import hashlib
import re
import secrets
import threading
import time
from urllib.parse import urlencode

import httpx

AUTHORIZE_URL = "https://discord.com/oauth2/authorize"
API = "https://discord.com/api/v10"
ISSUER = "https://discord.com"
SCOPES = "identify"
PENDING_TTL = 600  # seconds a sign-in attempt stays valid
CLIENT_ID_RE = re.compile(r"^\d{15,22}$")


class OAuthError(Exception):
    pass


def _challenge(verifier: str) -> str:
    digest = hashlib.sha256(verifier.encode()).digest()
    return base64.urlsafe_b64encode(digest).rstrip(b"=").decode()


class DiscordOAuth:
    def __init__(self, client_id: str, redirect_uri: str, client: httpx.Client | None = None) -> None:
        if not CLIENT_ID_RE.fullmatch(client_id or ""):
            raise ValueError("A Discord application ID is a 15 to 22 digit number")
        self.client_id = client_id
        self.redirect_uri = redirect_uri
        self._http = client or httpx.Client(timeout=20)
        self._pending: dict[str, tuple[str, float]] = {}
        self._lock = threading.Lock()

    def start(self) -> str:
        """Begin a sign-in; returns the discord.com URL to open in the browser."""
        state = secrets.token_urlsafe(24)
        verifier = secrets.token_urlsafe(64)
        now = time.time()
        with self._lock:
            self._pending = {s: v for s, v in self._pending.items() if v[1] > now}
            self._pending[state] = (verifier, now + PENDING_TTL)
        query = urlencode({
            "client_id": self.client_id,
            "response_type": "code",
            "redirect_uri": self.redirect_uri,
            "scope": SCOPES,
            "state": state,
            "code_challenge": _challenge(verifier),
            "code_challenge_method": "S256",
            "prompt": "consent",
        })
        return f"{AUTHORIZE_URL}?{query}"

    def finish(self, code: str, state: str, iss: str | None = None) -> dict:
        """Check state and issuer, exchange the code, read the profile, then
        revoke the token. Returns the profile only; no Discord token is kept."""
        with self._lock:
            entry = self._pending.pop(state or "", None)
        if entry is None or entry[1] < time.time():
            raise OAuthError("This sign-in link expired or was not started by SharD. Try again.")
        if iss and iss != ISSUER:
            raise OAuthError("The sign-in answer did not come from Discord.")
        if not code:
            raise OAuthError("Discord did not send a sign-in code.")
        data = self._post("/oauth2/token", {
            "grant_type": "authorization_code",
            "code": code,
            "redirect_uri": self.redirect_uri,
            "client_id": self.client_id,
            "code_verifier": entry[0],
        })
        access = data.get("access_token", "")
        try:
            return self._profile(access)
        finally:
            self._revoke(access)

    def _post(self, path: str, form: dict) -> dict:
        try:
            resp = self._http.post(f"{API}{path}", data=form)
        except httpx.TransportError as exc:
            raise OAuthError("Could not reach Discord.") from exc
        if resp.status_code != 200:
            raise OAuthError(f"Discord refused the sign-in ({resp.status_code}).")
        return resp.json()

    def _profile(self, access_token: str) -> dict:
        try:
            resp = self._http.get(f"{API}/users/@me", headers={"Authorization": f"Bearer {access_token}"})
        except httpx.TransportError as exc:
            raise OAuthError("Could not reach Discord.") from exc
        if resp.status_code != 200:
            raise OAuthError(f"Could not read your Discord profile ({resp.status_code}).")
        u = resp.json()
        return {
            "id": str(u["id"]),
            "username": u.get("username", ""),
            "display_name": u.get("global_name") or u.get("username", ""),
            "avatar": u.get("avatar"),
        }

    def _revoke(self, access_token: str) -> None:
        if not access_token:
            return
        try:
            self._http.post(f"{API}/oauth2/token/revoke", data={
                "token": access_token, "token_type_hint": "access_token", "client_id": self.client_id,
            })
        except httpx.TransportError:
            pass  # best effort; the token expires on its own


def avatar_url(profile: dict) -> str | None:
    if not profile.get("avatar"):
        return None
    return f"https://cdn.discordapp.com/avatars/{profile['id']}/{profile['avatar']}.png?size=64"
