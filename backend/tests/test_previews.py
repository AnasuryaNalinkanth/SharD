"""Previews: byte-range streaming that fetches only the pieces it needs,
viewer-made thumbnails, and safe inline types."""

from __future__ import annotations

import io
import random

import pytest
from fastapi.testclient import TestClient
from PIL import Image

from app.main import create_app
from app.services.encryption import Keyring
from app.services.engine import FileEngine
from app.services.library import Library
from app.services.manifest_store import ManifestStore
from app.services.retry import RetryPolicy
from app.services.streaming import ChunkCache, RangeNotSatisfiable, parse_range
from app.services.thumbnails import ThumbnailCache
from app.storage import LocalStorageAdapter

TOKEN = "t" * 32
H = {"X-SharD-Token": TOKEN}
DATA = random.Random(3).randbytes(4321)  # 5 pieces of 1000 bytes


class CountingAdapter(LocalStorageAdapter):
    def __init__(self, *a, **kw):
        super().__init__(*a, **kw)
        self.gets = 0

    def get(self, ref):
        self.gets += 1
        return super().get(ref)


@pytest.fixture(params=[False, True], ids=["plain", "encrypted"])
def lib(request, tmp_path) -> Library:
    keyring = Keyring(tmp_path / "keys") if request.param else None
    engine = FileEngine(
        CountingAdapter(tmp_path / "s", 2000),
        ManifestStore(tmp_path / "m"),
        1000,
        tmp_path / "staging",
        retry=RetryPolicy(attempts=2, base_delay=0),
        keyring=keyring,
    )
    lib = Library(engine, ThumbnailCache(tmp_path / "thumbs"))
    yield lib
    lib.close()


@pytest.fixture
def client(lib) -> TestClient:
    return TestClient(create_app(lib, TOKEN, max_upload_bytes=100_000))


def _upload(client, name="clip.mp4", data=DATA) -> dict:
    r = client.post(f"/api/files?name={name}", content=data, headers=H)
    assert r.status_code == 201, r.text
    return r.json()


def test_parse_range():
    assert parse_range(None, 100) is None
    assert parse_range("bytes=0-", 100) == (0, 99)
    assert parse_range("bytes=10-19", 100) == (10, 19)
    assert parse_range("bytes=90-500", 100) == (90, 99)
    assert parse_range("bytes=-10", 100) == (90, 99)
    assert parse_range("bytes=-500", 100) == (0, 99)
    assert parse_range("bytes=0-1,5-6", 100) is None  # multi-range: whole file
    assert parse_range("items=0-1", 100) is None
    assert parse_range("bytes=abc", 100) is None
    with pytest.raises(RangeNotSatisfiable):
        parse_range("bytes=100-", 100)


def test_range_fetches_only_covering_pieces(client, lib):
    info = _upload(client)
    adapter = lib.engine.adapter
    adapter.gets = 0
    r = client.get(f"/api/files/{info['id']}/stream", headers={**H, "Range": "bytes=2500-2600"})
    assert r.status_code == 206
    assert r.content == DATA[2500:2601]
    assert r.headers["content-range"] == "bytes 2500-2600/4321"
    assert r.headers["accept-ranges"] == "bytes"
    assert r.headers["content-type"] == "video/mp4"
    lib.chunk_cache._pool.shutdown(wait=True)  # let the read-ahead of piece 3 finish
    # piece 2, piece 3 read ahead, and the last piece (4) warmed for the player; never 0 or 1
    assert adapter.gets == 3


def test_range_across_pieces_and_cache(client, lib):
    info = _upload(client)
    url = f"/api/files/{info['id']}/stream"
    r = client.get(url, headers={**H, "Range": "bytes=900-3100"})
    assert r.status_code == 206 and r.content == DATA[900:3101]
    lib.chunk_cache._pool.shutdown(wait=True)
    adapter = lib.engine.adapter
    adapter.gets = 0
    again = client.get(url, headers={**H, "Range": "bytes=1000-1999"})
    assert again.content == DATA[1000:2000]
    assert adapter.gets == 0  # served from the cache


def test_whole_file_suffix_and_errors(client, lib):
    info = _upload(client)
    url = f"/api/files/{info['id']}/stream"
    full = client.get(url, headers=H)
    assert full.status_code == 200 and full.content == DATA
    assert full.headers["content-length"] == "4321"
    tail = client.get(url, headers={**H, "Range": "bytes=-21"})
    assert tail.status_code == 206 and tail.content == DATA[-21:]
    bad = client.get(url, headers={**H, "Range": "bytes=5000-"})
    assert bad.status_code == 416 and bad.headers["content-range"] == "bytes */4321"
    head = client.head(url, headers={**H, "Range": "bytes=0-9"})
    assert head.status_code == 206 and head.headers["content-length"] == "10" and head.content == b""
    assert client.get(url).status_code == 401  # token still required
    assert client.get("/api/files/" + "0" * 32 + "/stream", headers=H).status_code == 404


def test_corrupt_piece_is_an_error_not_bad_bytes(client, lib):
    info = _upload(client)
    manifest = lib.engine.store.load(info["id"])
    path = lib.engine.adapter._path(manifest.chunks[1].storage_ref)
    path.write_bytes(b"x" * len(path.read_bytes()))
    r = client.get(f"/api/files/{info['id']}/stream", headers={**H, "Range": "bytes=1000-1100"})
    assert r.status_code == 500
    assert "verification" in r.json()["detail"]


def test_empty_file_streams(client):
    info = _upload(client, "empty.mp3", b"")
    r = client.get(f"/api/files/{info['id']}/stream", headers=H)
    assert r.status_code == 200 and r.content == b""


def test_html_is_never_served_as_a_page(client):
    info = _upload(client, "page.html", b"<script>alert(1)</script>")
    for path in ("stream", "content"):
        r = client.get(f"/api/files/{info['id']}/{path}", headers=H)
        assert r.headers["content-type"] == "application/octet-stream", path
    svg = _upload(client, "x.svg", b"<svg xmlns='http://www.w3.org/2000/svg'/>")
    assert client.get(f"/api/files/{svg['id']}/stream", headers=H).headers["content-type"] == "application/octet-stream"
    dl = client.get(f"/api/files/{info['id']}/content?download=1", headers=H)
    assert dl.headers["content-type"].startswith("text/html")  # attachment keeps its real type
    assert "attachment" in dl.headers["content-disposition"]


def _jpeg(w=1280, h=720) -> bytes:
    buf = io.BytesIO()
    Image.new("RGB", (w, h), (10, 200, 30)).save(buf, "JPEG")
    return buf.getvalue()


def test_viewer_made_thumbnail(client, lib):
    video = _upload(client)
    assert not video["has_thumbnail"]
    r = client.put(f"/api/files/{video['id']}/thumbnail", content=_jpeg(), headers=H)
    assert r.status_code == 204, r.text
    assert client.get(f"/api/files/{video['id']}", headers=H).json()["has_thumbnail"]
    with Image.open(io.BytesIO(client.get(f"/api/files/{video['id']}/thumbnail", headers=H).content)) as im:
        assert im.format == "WEBP" and max(im.size) <= 320

    pdf = _upload(client, "doc.pdf")
    assert client.put(f"/api/files/{pdf['id']}/thumbnail", content=b"not an image", headers=H).status_code == 400
    other = _upload(client, "data.bin")
    assert client.put(f"/api/files/{other['id']}/thumbnail", content=_jpeg(), headers=H).status_code == 400
    big = b"\xff" * (5 * 1024 * 1024 + 1)
    assert client.put(f"/api/files/{pdf['id']}/thumbnail", content=big, headers=H).status_code == 413


def test_delete_clears_cached_pieces(client, lib):
    info = _upload(client)
    client.get(f"/api/files/{info['id']}/stream", headers=H)
    lib.chunk_cache._pool.shutdown(wait=True)
    assert any(k[0] == info["id"] for k in lib.chunk_cache._items)
    client.delete(f"/api/files/{info['id']}", headers=H)
    assert not any(k[0] == info["id"] for k in lib.chunk_cache._items)


def test_cache_is_bounded():
    cache = ChunkCache(max_bytes=2500)
    for i in range(5):
        cache.get(("f", i), lambda i=i: bytes([i]) * 1000)
    assert sorted(k[1] for k in cache._items) == [3, 4]
    assert cache._size == 2000
    cache.close()
