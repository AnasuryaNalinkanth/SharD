"""Sign in with Discord (OAuth2 authorization code + PKCE, identify scope),
against an in-memory fake of Discord's OAuth endpoints. No network."""

from __future__ import annotations

import base64
import hashlib
import json
from pathlib import Path
from urllib.parse import parse_qs, urlparse

import httpx
import pytest
from fastapi.testclient import TestClient

from app.core.app_state import AppState
from app.core.config import Settings
from app.core.discord_oauth import DiscordOAuth
from app.core.user_config import UserConfig
from app.main import create_app
from app.services.engine import FileEngine
from app.services.library import Library
from app.services.thumbnails import ThumbnailCache

TOKEN = "t" * 32
H = {"X-SharD-Token": TOKEN}
CLIENT_ID = "123456789012345678"
REDIRECT = "http://127.0.0.1:53134/auth/callback"
USER = {"id": "80351110224678912", "username": "nelly", "global_name": "Nelly", "avatar": "abc"}


class FakeDiscordOAuth:
    def __init__(self) -> None:
        self.codes: dict[str, str] = {}  # code -> code_challenge
        self.token_forms: list[dict] = []
        self.revoked: list[str] = []
        self.live_tokens: set[str] = set()

    def authorize(self, url: str) -> str:
        """Simulate the user pressing Authorize: returns Discord's redirect URL."""
        q = {k: v[0] for k, v in parse_qs(urlparse(url).query).items()}
        assert q["scope"] == "identify"
        assert q["code_challenge_method"] == "S256"
        code = f"code{len(self.codes)}"
        self.codes[code] = q["code_challenge"]
        return f"{q['redirect_uri']}?code={code}&state={q['state']}&iss=https%3A%2F%2Fdiscord.com"

    def handler(self, req: httpx.Request) -> httpx.Response:
        path = req.url.path
        if path.endswith("/oauth2/token") and req.method == "POST":
            form = {k: v[0] for k, v in parse_qs(req.content.decode()).items()}
            self.token_forms.append(form)
            challenge = self.codes.pop(form.get("code", ""), None)
            verifier = form.get("code_verifier", "")
            calc = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).rstrip(b"=").decode()
            if challenge is None or calc != challenge or form.get("redirect_uri") != REDIRECT:
                return httpx.Response(400, json={"error": "invalid_grant"})
            tok = f"access-{len(self.token_forms)}"
            self.live_tokens.add(tok)
            return httpx.Response(200, json={"access_token": tok, "token_type": "Bearer",
                                             "expires_in": 604800, "refresh_token": "r", "scope": "identify"})
        if path.endswith("/oauth2/token/revoke"):
            form = {k: v[0] for k, v in parse_qs(req.content.decode()).items()}
            self.revoked.append(form["token"])
            self.live_tokens.discard(form["token"])
            return httpx.Response(200, json={})
        if path.endswith("/users/@me"):
            if req.headers.get("authorization", "").removeprefix("Bearer ") not in self.live_tokens:
                return httpx.Response(401, json={"message": "401: Unauthorized"})
            return httpx.Response(200, json=dict(USER))
        return httpx.Response(404)


@pytest.fixture
def fake() -> FakeDiscordOAuth:
    return FakeDiscordOAuth()


@pytest.fixture
def make_oauth(fake):
    def _make(client_id: str, redirect: str) -> DiscordOAuth:
        return DiscordOAuth(client_id, redirect, client=httpx.Client(transport=httpx.MockTransport(fake.handler)))

    return _make


def _build_library(root: Path) -> Library:
    s = UserConfig.load(root / "config.json").settings_for(Settings.from_env(), root)
    return Library(FileEngine.from_settings(s), ThumbnailCache(root / "thumbnails"))


@pytest.fixture
def state(tmp_path, make_oauth) -> AppState:
    return AppState(tmp_path / "data", make_oauth(CLIENT_ID, REDIRECT), _build_library,
                    redirect_uri=REDIRECT, make_oauth=make_oauth)


@pytest.fixture
def client(state) -> TestClient:
    return TestClient(create_app(None, TOKEN, 100_000, state=state))


def _sign_in(client, fake) -> httpx.Response:
    url = client.post("/api/auth/start", headers=H).json()["url"]
    assert url.startswith("https://discord.com/oauth2/authorize?")
    back = urlparse(fake.authorize(url))
    return client.get(f"{back.path}?{back.query}")


def test_signed_out_first_launch(client):
    me = client.get("/api/auth/me", headers=H).json()
    assert me == {"signed_in": False, "user": None, "sign_in_available": True,
                  "needs_client_id": False, "redirect_uri": REDIRECT, "problem": None}
    r = client.get("/api/files", headers=H)
    assert r.status_code == 401 and r.json()["code"] == "signed_out"
    assert client.get("/api/settings/storage", headers=H).status_code == 401


def test_auth_api_needs_launch_token(client):
    assert client.get("/api/auth/me").status_code == 401
    assert client.post("/api/auth/start").status_code == 401


def test_sign_in_round_trip(client, fake, state, tmp_path):
    r = _sign_in(client, fake)
    assert r.status_code == 200 and "Signed in as Nelly" in r.text
    form = fake.token_forms[0]
    assert form["grant_type"] == "authorization_code" and form["client_id"] == CLIENT_ID
    assert "client_secret" not in form and len(form["code_verifier"]) >= 43
    me = client.get("/api/auth/me", headers=H).json()
    assert me["signed_in"] and me["user"]["display_name"] == "Nelly"
    assert me["user"]["avatar_url"].startswith("https://cdn.discordapp.com/avatars/80351110224678912/")
    assert client.get("/api/files", headers=H).json() == []
    # the Discord access token was used once, revoked, and never written to disk
    assert fake.revoked == ["access-1"] and not fake.live_tokens
    data = tmp_path / "data"
    on_disk = "".join(p.read_text(encoding="utf-8") for p in data.rglob("*.json"))
    assert "access-" not in on_disk and '"r"' not in on_disk
    assert json.loads((data / "session.json").read_text()) == {"user_id": USER["id"]}


def test_state_is_single_use_and_checked(client, fake):
    url = client.post("/api/auth/start", headers=H).json()["url"]
    back = urlparse(fake.authorize(url))
    assert client.get(f"{back.path}?{back.query}").status_code == 200
    again = client.get(f"{back.path}?{back.query}")  # replay
    assert again.status_code == 400 and "expired" in again.text
    forged = client.get("/auth/callback?code=x&state=not-ours")
    assert forged.status_code == 400
    assert len(fake.token_forms) == 1  # neither reached Discord


def test_wrong_issuer_rejected(client, fake):
    url = client.post("/api/auth/start", headers=H).json()["url"]
    back = fake.authorize(url).replace("iss=https%3A%2F%2Fdiscord.com", "iss=https%3A%2F%2Fevil.example")
    u = urlparse(back)
    r = client.get(f"{u.path}?{u.query}")
    assert r.status_code == 400 and not fake.token_forms


def test_user_cancelled(client, fake):
    r = client.get("/auth/callback?error=access_denied&state=x")
    assert r.status_code == 400 and "cancelled" in r.text
    assert client.get("/api/auth/me", headers=H).json()["signed_in"] is False


def test_callback_page_escapes_names(client, fake, monkeypatch):
    monkeypatch.setitem(USER, "global_name", "<script>x</script>")
    r = _sign_in(client, fake)
    assert "<script>" not in r.text and "&lt;script&gt;" in r.text


def test_sign_out_and_resume(client, fake, state, tmp_path, make_oauth):
    _sign_in(client, fake)
    client.post("/api/files?name=a.txt", content=b"hello", headers=H)
    assert client.post("/api/auth/logout", headers=H).status_code == 204
    assert client.get("/api/files", headers=H).status_code == 401
    # data stays; signing back in reopens it
    _sign_in(client, fake)
    assert [f["name"] for f in client.get("/api/files", headers=H).json()] == ["a.txt"]
    # a new launch resumes the session without Discord
    again = AppState(tmp_path / "data", make_oauth(CLIENT_ID, REDIRECT), _build_library, redirect_uri=REDIRECT)
    assert again.resume() and again.user["id"] == USER["id"]


def test_legacy_files_move_to_first_user(client, fake, tmp_path):
    data = tmp_path / "data"
    old = _build_library(data)  # files added before sign-in existed
    src = tmp_path / "old.txt"
    src.write_bytes(b"from before sign-in")
    old.add(src, "old.txt")
    _sign_in(client, fake)
    names = [f["name"] for f in client.get("/api/files", headers=H).json()]
    assert names == ["old.txt"]
    assert (data / "users" / USER["id"] / "manifests").is_dir()


def test_enter_client_id(tmp_path, make_oauth, fake):
    st = AppState(tmp_path / "data", None, _build_library, redirect_uri=REDIRECT, make_oauth=make_oauth)
    c = TestClient(create_app(None, TOKEN, 100_000, state=st))
    me = c.get("/api/auth/me", headers=H).json()
    assert me["needs_client_id"] and not me["sign_in_available"]
    assert c.post("/api/auth/start", headers=H).status_code == 503
    assert c.post("/api/auth/client-id", json={"client_id": "not a number"}, headers=H).status_code == 400
    r = c.post("/api/auth/client-id", json={"client_id": f" {CLIENT_ID} "}, headers=H)
    assert r.status_code == 200 and r.json()["sign_in_available"]
    assert st.saved_client_id() == CLIENT_ID
    assert _sign_in(c, fake).status_code == 200


def test_port_problem_blocks_sign_in(tmp_path, make_oauth):
    st = AppState(tmp_path / "data", make_oauth(CLIENT_ID, REDIRECT), _build_library,
                  redirect_uri=REDIRECT, oauth_problem="Port 53134 is in use")
    c = TestClient(create_app(None, TOKEN, 100_000, state=st))
    assert c.get("/api/auth/me", headers=H).json()["problem"] == "Port 53134 is in use"
    r = c.post("/api/auth/start", headers=H)
    assert r.status_code == 503 and "in use" in r.json()["detail"]


def test_token_exchange_failure_is_reported(client, fake):
    url = client.post("/api/auth/start", headers=H).json()["url"]
    back = urlparse(fake.authorize(url))
    fake.codes.clear()  # Discord no longer recognises the code
    r = client.get(f"{back.path}?{back.query}")
    assert r.status_code == 400 and "refused" in r.text
    assert client.get("/api/auth/me", headers=H).json()["signed_in"] is False


def test_client_id_validated():
    with pytest.raises(ValueError):
        DiscordOAuth("abc", REDIRECT)


def test_users_get_separate_bots(tmp_path):
    base = Settings.from_env()
    a = UserConfig(storage_provider="discord", discord_bot_token="A" * 30, discord_channel_id="1")
    b = UserConfig()
    sa, sb = a.settings_for(base, tmp_path / "a"), b.settings_for(base, tmp_path / "b")
    assert sa.storage_provider == "discord" and sa.discord_bot_token == "A" * 30
    assert sb.storage_provider == "local" and sb.discord_bot_token == ""
    assert sb.manifest_root == tmp_path / "b" / "manifests"



def test_health_answers_while_signed_out(client):
    assert client.get("/api/health", headers=H).json() == {"ok": True, "provider": None}
