"""Photos: albums, date taken from EXIF, duplicates, and their backup."""

from __future__ import annotations

import io
import random
from datetime import datetime

from PIL import Image

from tests.test_api import H, _png, client, lib  # noqa: F401  (fixtures)
from tests.test_backup import connect, fake, make_pc  # noqa: F401
from tests.test_file_management import up


def _blocks(seed: int, size=(360, 320), fmt="PNG", quality=90) -> bytes:
    """A 9x8 grid of distinct grey levels, scaled up: a picture with a stable
    perceptual hash that survives resizing and JPEG."""
    levels = random.Random(seed).sample(range(0, 256, 3), 72)
    small = Image.new("L", (9, 8))
    small.putdata(levels)
    im = small.resize(size, Image.Resampling.NEAREST).convert("RGB")
    buf = io.BytesIO()
    im.save(buf, fmt, **({"quality": quality} if fmt == "JPEG" else {}))
    return buf.getvalue()


def _jpeg_taken(when: str, offset: str | None = None) -> bytes:
    im = Image.new("RGB", (64, 48), (90, 120, 200))
    exif = Image.Exif()
    if offset is None:
        exif[0x0132] = when  # DateTime (IFD0)
    else:
        sub = exif.get_ifd(0x8769)
        sub[0x9003] = when  # DateTimeOriginal
        sub[0x9011] = offset
    buf = io.BytesIO()
    im.save(buf, "JPEG", exif=exif)
    return buf.getvalue()


def test_album_lifecycle(client, lib):
    a = up(client, "a.png", _png(40, 30))
    b = up(client, "b.png", _png(30, 40))
    c = up(client, "c.png", _png(20, 20))
    r = client.post("/api/albums", json={"name": "Holiday", "files": [a["id"], b["id"]]}, headers=H)
    assert r.status_code == 201, r.text
    album = r.json()
    assert (album["name"], album["count"], album["cover"]) == ("Holiday", 2, b["id"])
    aid = album["id"]

    r = client.post(f"/api/albums/{aid}/files", json={"add": [c["id"], a["id"]], "remove": [b["id"]]}, headers=H)
    assert [f["name"] for f in r.json()["files"]] == ["a.png", "c.png"]
    assert client.patch(f"/api/albums/{aid}", json={"name": "Trip"}, headers=H).json()["name"] == "Trip"
    assert [x["name"] for x in client.get("/api/albums", headers=H).json()] == ["Trip"]

    # trashed photos are hidden in the album; deleted ones leave it
    client.post(f"/api/files/{a['id']}/trash", headers=H)
    assert client.get(f"/api/albums/{aid}", headers=H).json()["count"] == 1
    client.post(f"/api/files/{a['id']}/restore", headers=H)
    client.delete(f"/api/files/{c['id']}", headers=H)
    assert [f["id"] for f in client.get(f"/api/albums/{aid}", headers=H).json()["files"]] == [a["id"]]
    assert lib.albums.get(aid)["files"] == [a["id"]]

    # deleting the album keeps the photo
    assert client.delete(f"/api/albums/{aid}", headers=H).status_code == 204
    assert client.get(f"/api/albums/{aid}", headers=H).status_code == 404
    assert client.get(f"/api/files/{a['id']}", headers=H).status_code == 200


def test_album_bad_requests(client):
    assert client.post("/api/albums", json={"name": "x", "files": ["f" * 32]}, headers=H).status_code == 404
    assert client.post("/api/albums", json={"name": "x", "files": ["../etc"]}, headers=H).status_code == 400
    assert client.post("/api/albums/" + "e" * 32 + "/files", json={"add": []}, headers=H).status_code == 404
    v1 = up(client, "v.png", _png(10, 10))
    up(client, "v.png", _png(12, 12))  # v1 becomes an older version
    assert client.post("/api/albums", json={"name": "x", "files": [v1["id"]]}, headers=H).status_code == 400


def test_album_follows_new_version(client):
    v1 = up(client, "p.png", _png(10, 10))
    aid = client.post("/api/albums", json={"name": "A", "files": [v1["id"]]}, headers=H).json()["id"]
    v2 = up(client, "p.png", _png(14, 14))
    assert [f["id"] for f in client.get(f"/api/albums/{aid}", headers=H).json()["files"]] == [v2["id"]]


def test_date_taken_from_exif(client):
    f = up(client, "shot.jpg", _jpeg_taken("2020:05:17 10:30:00"))
    assert datetime.fromisoformat(f["taken_at"]).timestamp() == datetime(2020, 5, 17, 10, 30).timestamp()
    g = up(client, "shot2.jpg", _jpeg_taken("2019:12:31 23:00:00", "+05:30"))
    assert g["taken_at"] == "2019-12-31T17:30:00+00:00"
    assert up(client, "plain.png", _png(20, 20))["taken_at"] is None
    assert up(client, "bad.jpg", _jpeg_taken("not a date"))["taken_at"] is None


def test_duplicates_identical_and_similar(client):
    same = _blocks(1)
    a = up(client, "a.png", same)
    folder = client.post("/api/folders", json={"name": "F"}, headers=H).json()
    b = up(client, "copy of a.png", same, folder["id"])
    c = up(client, "small.jpg", _blocks(2, (180, 160), "JPEG", 70))
    d = up(client, "big.png", _blocks(2))
    up(client, "other.png", _blocks(3))
    up(client, "flat1.png", _png(50, 50))
    up(client, "flat2.png", _png(60, 60))  # one colour: never called similar
    up(client, "x.txt", b"same")
    up(client, "y.txt", b"same")  # not media: left out by default
    groups = client.get("/api/duplicates", headers=H).json()
    got = sorted((g["reason"], sorted(f["id"] for f in g["files"])) for g in groups)
    assert got == sorted([("identical", sorted([a["id"], b["id"]])), ("similar", sorted([c["id"], d["id"]]))])
    every = client.get("/api/duplicates?media=0", headers=H).json()
    assert len(every) == 3


def test_new_pc_gets_albums_stars_versions_and_dates(fake, tmp_path):
    pc1, _ = make_pc(fake, tmp_path / "pc1")
    connect(pc1)
    v1 = pc1.post("/api/files?name=p.jpg", content=_jpeg_taken("2021:01:02 03:04:05"), headers=H).json()
    v2 = pc1.post("/api/files?name=p.jpg", content=_jpeg_taken("2021:06:07 08:09:10"), headers=H).json()
    pc1.post(f"/api/files/{v2['id']}/star", json={"starred": True}, headers=H)
    aid = pc1.post("/api/albums", json={"name": "Best", "files": [v2["id"]]}, headers=H).json()["id"]
    key = pc1.get("/api/settings/recovery-key", headers=H).json()["recovery_key"]

    pc2, lib2 = make_pc(fake, tmp_path / "pc2")
    connect(pc2)
    r = pc2.post("/api/settings/restore", headers=H, json={"recovery_key": key}).json()
    assert r["restored"] == 2 and r["albums"] == 1
    cur = pc2.get(f"/api/files/{v2['id']}", headers=H).json()
    assert cur["starred"] and cur["versions"] == 1 and cur["taken_at"] == v2["taken_at"]
    assert [v["id"] for v in pc2.get(f"/api/files/{v2['id']}/versions", headers=H).json()] == [v1["id"]]
    assert [f["id"] for f in pc2.get(f"/api/albums/{aid}", headers=H).json()["files"]] == [v2["id"]]
