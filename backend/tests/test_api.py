"""Local app API: token gate, upload, list, thumbnail, content, delete."""

from __future__ import annotations

import io
import random

import pytest
from fastapi.testclient import TestClient
from PIL import Image

from app.main import create_app
from app.services.engine import FileEngine
from app.services.library import Library, clean_filename
from app.services.manifest_store import ManifestStore
from app.services.retry import RetryPolicy
from app.services.thumbnails import ThumbnailCache
from app.storage import LocalStorageAdapter
from tests.conftest import stored_files

TOKEN = "t" * 32
H = {"X-SharD-Token": TOKEN}


@pytest.fixture
def lib(tmp_path) -> Library:
    engine = FileEngine(
        LocalStorageAdapter(tmp_path / "s", 2000),
        ManifestStore(tmp_path / "m"),
        1000,
        tmp_path / "staging",
        retry=RetryPolicy(attempts=2, base_delay=0),
    )
    return Library(engine, ThumbnailCache(tmp_path / "thumbs"))


@pytest.fixture
def client(lib) -> TestClient:
    return TestClient(create_app(lib, TOKEN, max_upload_bytes=100_000))


def _png(w=800, h=600) -> bytes:
    buf = io.BytesIO()
    Image.new("RGB", (w, h), (63, 74, 232)).save(buf, "PNG")
    return buf.getvalue()


def test_token_required(client):
    assert client.get("/api/files").status_code == 401
    assert client.get("/api/files", headers={"X-SharD-Token": "wrong" * 8}).status_code == 401
    assert client.get("/api/files", headers=H).json() == []
    assert client.get(f"/api/files?t={TOKEN}").status_code == 200


def test_upload_list_content_delete(client, lib, tmp_path):
    data = random.Random(7).randbytes(4321)
    r = client.post("/api/files?name=report.pdf", content=data, headers=H)
    assert r.status_code == 201, r.text
    info = r.json()
    assert (info["name"], info["size"], info["chunks"], info["kind"]) == ("report.pdf", 4321, 5, "document")
    assert not info["has_thumbnail"]

    assert [f["id"] for f in client.get("/api/files", headers=H).json()] == [info["id"]]

    got = client.get(f"/api/files/{info['id']}/content?download=1", headers=H)
    assert got.content == data
    assert got.headers["content-type"] == "application/pdf"
    assert "attachment" in got.headers["content-disposition"]
    assert not list((tmp_path / "staging").iterdir())  # served copy removed

    assert client.get(f"/api/files/{info['id']}/check", headers=H).json()["ok"]
    assert client.delete(f"/api/files/{info['id']}", headers=H).status_code == 204
    assert client.get("/api/files", headers=H).json() == []
    assert stored_files(tmp_path / "s") == []


def test_image_gets_small_thumbnail_full_file_only_on_request(client, lib):
    png = _png()
    info = client.post("/api/files?name=holiday.png", content=png, headers=H).json()
    assert info["has_thumbnail"] and info["kind"] == "image"

    gets_before = lib.engine.adapter.get_calls
    thumb = client.get(f"/api/files/{info['id']}/thumbnail", headers=H)
    assert thumb.status_code == 200 and thumb.headers["content-type"] == "image/webp"
    assert max(Image.open(io.BytesIO(thumb.content)).size) <= 320
    assert lib.engine.adapter.get_calls == gets_before  # thumbnail never touches chunks

    full = client.get(f"/api/files/{info['id']}/content", headers=H)
    assert full.content == png
    assert lib.engine.adapter.get_calls > gets_before

    client.delete(f"/api/files/{info['id']}", headers=H)
    assert not lib.thumbs.has(info["id"])


def test_corrupt_image_stored_without_thumbnail(client):
    info = client.post("/api/files?name=broken.jpg", content=b"\xff\xd8\xffnot really", headers=H).json()
    assert info["kind"] == "image" and not info["has_thumbnail"]


def test_upload_limit(client):
    r = client.post("/api/files?name=big.bin", content=b"x" * 100_001, headers=H)
    assert r.status_code == 413


def test_corrupt_chunk_blocks_download(client, lib):
    info = client.post("/api/files?name=a.bin", content=b"a" * 2500, headers=H).json()
    m = lib.engine.store.load(info["id"])
    p = lib.engine.adapter._path(m.chunks[1].storage_ref)
    p.write_bytes(b"b" * 1000)
    r = client.get(f"/api/files/{info['id']}/content", headers=H)
    assert r.status_code == 500 and "verification" in r.json()["detail"]
    assert client.get(f"/api/files/{info['id']}/check", headers=H).json()["corrupt"] == [1]


@pytest.mark.parametrize("fid", ["../../etc", "x" * 32, "0" * 31])
def test_unknown_or_bad_ids_404(client, fid):
    assert client.get(f"/api/files/{fid}", headers=H).status_code == 404


def test_zero_byte_upload(client):
    info = client.post("/api/files?name=empty.txt", content=b"", headers=H).json()
    assert info["size"] == 0 and info["chunks"] == 0
    assert client.get(f"/api/files/{info['id']}/content", headers=H).content == b""


@pytest.mark.parametrize(
    "raw,expected",
    [
        ("..\\..\\evil.exe", "evil.exe"),
        ("../../etc/passwd", "passwd"),
        ("con:tr<o>l\x00.txt", "con_tr_o_l_.txt"),
        ("   ", "file"),
        ("photo.JPG", "photo.JPG"),
    ],
)
def test_clean_filename(raw, expected):
    assert clean_filename(raw) == expected


def test_startup_cleanup_removes_stale_thumbnails(lib):
    lib.thumbs.path("a" * 32).write_bytes(b"x")
    assert lib.startup_cleanup()["thumbnails_removed"] == 1
