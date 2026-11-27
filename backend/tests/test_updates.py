"""Update check and install against a fake GitHub (no network)."""

from __future__ import annotations

import hashlib

import httpx
import pytest
from fastapi.testclient import TestClient

from app.api.updates import build_updates_router
from app.services.updates import API_LATEST, UpdateError, Updater, parse_version, remove_old_exe

NEW_EXE = b"MZ new SharD build" * 100
DL = "https://github.com/AnasuryaNalinkanth/SharD/releases/download/v0.2.0/SharD.exe"
CDN = "https://release-assets.githubusercontent.com/x/SharD.exe"


def fake_github(tag="v0.2.0", digest=None, url=DL, body=NEW_EXE, status=200):
    digest = digest if digest is not None else "sha256:" + hashlib.sha256(NEW_EXE).hexdigest()

    def handler(req: httpx.Request) -> httpx.Response:
        if str(req.url) == API_LATEST:
            if status != 200:
                return httpx.Response(status)
            return httpx.Response(200, json={
                "tag_name": tag, "body": "Fixes", "html_url": "https://github.com/AnasuryaNalinkanth/SharD/releases/tag/" + tag,
                "assets": [{"name": "SharD.exe", "size": len(NEW_EXE), "digest": digest, "browser_download_url": url}],
            })
        if str(req.url) == DL:
            return httpx.Response(302, headers={"Location": CDN})
        if str(req.url) == CDN:
            return httpx.Response(200, content=body)
        return httpx.Response(404)

    return lambda: httpx.Client(transport=httpx.MockTransport(handler), follow_redirects=True)


@pytest.fixture
def exe(tmp_path):
    p = tmp_path / "app" / "SharD.exe"
    p.parent.mkdir()
    p.write_bytes(b"MZ old build")
    return p


def test_versions():
    assert parse_version("v0.1.2") == (0, 1, 2) and parse_version("0.10.0") > parse_version("0.9.9")
    assert parse_version("latest") is None


def test_check_reports_newer_release(exe):
    u = Updater("0.1.2", exe=exe, client=fake_github())
    info = u.check()
    assert info["update_available"] and info["can_install"] and info["latest"] == "0.2.0"
    assert not Updater("0.2.0", exe=exe, client=fake_github()).check()["update_available"]
    assert not Updater("0.3.0", exe=exe, client=fake_github()).check()["update_available"]
    from_source = Updater("0.1.2", exe=None, client=fake_github()).check()
    assert from_source["update_available"] and not from_source["can_install"]


def test_check_errors_are_friendly(exe):
    with pytest.raises(UpdateError, match="No SharD releases"):
        Updater("0.1.2", exe=exe, client=fake_github(status=404)).check()


def test_install_verifies_swaps_and_restarts(exe):
    restarted = []
    u = Updater("0.1.2", exe=exe, client=fake_github(), restart=restarted.append)
    assert u.install() == {"installed": "0.2.0"}
    assert exe.read_bytes() == NEW_EXE and restarted == [exe]
    old = exe.with_name("SharD.old.exe")
    assert old.read_bytes() == b"MZ old build"
    assert not exe.with_name(".SharD-update.part").exists()
    remove_old_exe(exe)
    assert not old.exists()


@pytest.mark.parametrize("kw, match", [
    ({"body": NEW_EXE[:-1] + b"X"}, "checksum"),
    ({"digest": ""}, "checksum"),
    ({"url": "https://evil.example.com/SharD.exe"}, "Unexpected download"),
])
def test_install_refuses_bad_updates(exe, kw, match):
    restarted = []
    u = Updater("0.1.2", exe=exe, client=fake_github(**kw), restart=restarted.append)
    with pytest.raises(UpdateError, match=match):
        u.install()
    assert exe.read_bytes() == b"MZ old build" and not restarted
    assert not exe.with_name(".SharD-update.part").exists()


def test_install_when_up_to_date(exe):
    with pytest.raises(UpdateError, match="latest"):
        Updater("0.2.0", exe=exe, client=fake_github(), restart=lambda e: None).install()


def test_routes(exe):
    from fastapi import FastAPI

    paused = []
    restarted = []
    app = FastAPI()
    u = Updater("0.1.2", exe=exe, client=fake_github(), restart=restarted.append)
    app.include_router(build_updates_router(u, lambda: paused.append(1)))
    c = TestClient(app)
    assert c.get("/api/updates").json()["latest"] == "0.2.0"
    assert c.post("/api/updates/install").json() == {"installed": "0.2.0"}
    assert restarted == [exe]


def test_update_routes_need_app_token(exe):
    from app.main import create_app

    c = TestClient(create_app(object(), "t" * 32, 10, updater=Updater("0.1.2", exe=exe, client=fake_github())))
    assert c.get("/api/updates").status_code == 401
    assert c.get("/api/updates", headers={"X-SharD-Token": "t" * 32}).json()["update_available"]
