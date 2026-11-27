"""Folder / multi-file links, password links, links for one person, contacts."""

from __future__ import annotations

import os

import pytest
from fastapi.testclient import TestClient

from app.main import create_app
from app.services.encryption import Keyring
from app.services.engine import FileEngine
from app.services.library import Library
from app.services.link_keys import LinkLockedError
from app.services.manifest_store import ManifestStore
from app.services.sharing import SharingError, open_bundle, seal_bundle
from app.services.thumbnails import ThumbnailCache
from app.storage import LocalStorageAdapter
from tests.test_sharing import FAST, H, add, fake, friend, owner, wire  # noqa: F401  (fixtures)


@pytest.fixture
def stranger(fake, tmp_path) -> Library:
    root = tmp_path / "stranger"
    lib = Library(
        FileEngine(LocalStorageAdapter(root / "storage", 2000), ManifestStore(root / "manifests"), 1000,
                   root / "staging", retry=FAST, keyring=Keyring(root / "keys")),
        ThumbnailCache(root / "thumbnails"),
    )
    yield wire(lib, fake, with_bot=False)
    lib.close()


def test_folder_link_keeps_structure(owner, friend, tmp_path):
    trip = owner.create_folder("Trip")
    day = owner.create_folder("Day 1", trip["id"])
    a, da = add(owner, tmp_path, 2500, "a.mp4")
    b, db = add(owner, tmp_path, 1300, "b.txt")
    c, dc = add(owner, tmp_path, 700, "c.txt")
    owner.move(a.id, trip["id"])
    owner.move(b.id, day["id"])
    share = owner.sharing.create_many([], [trip["id"]], days=3)
    assert (share["name"], share["count"], share["size"]) == ("Trip", 2, 3800)

    got = friend.sharing.open_link(share["link"])
    assert got["count"] == 2 and got["name"] == "Trip"
    assert sorted(f["path"] for f in got["files"]) == ["Trip/Day 1/b.txt", "Trip/a.mp4"]
    i_b = next(f["index"] for f in got["files"] if f["name"] == "b.txt")
    assert b"".join(friend.sharing.reader(got["id"], i_b).iter_range(100, 199)) == db[100:200]

    r = friend.sharing.save_all(got["id"])
    assert len(r["jobs"]) == 2
    assert friend.transfers.wait_idle(10)
    mine = {f.name: f for f in friend.search()}
    assert mine["a.mp4"].path == "Trip" and mine["b.txt"].path == "Trip/Day 1"
    assert friend.restore_to(mine["b.txt"].id, tmp_path / "b.out").read_bytes() == db

    # a selection of loose files and a folder
    mixed = owner.sharing.create_many([c.id], [day["id"]])
    assert mixed["name"] == "2 files" and mixed["count"] == 2


def test_password_link(owner, friend, tmp_path):
    info, data = add(owner, tmp_path, 1800, "secret.txt")
    with pytest.raises(SharingError, match="at least 8"):
        owner.sharing.create(info.id, password="short")
    share = owner.sharing.create(info.id, password="correct horse")
    assert share["protection"] == "password" and "#p." in share["link"]
    with pytest.raises(LinkLockedError) as e:
        friend.sharing.open_link(share["link"])
    assert e.value.needs == "password"
    with pytest.raises(LinkLockedError, match="wrong"):
        friend.sharing.open_link(share["link"], "wrong password")
    got = friend.sharing.open_link(share["link"], "correct horse")
    assert got["protection"] == "password"
    # kept unlocked on this PC: previews need no password again
    assert b"".join(friend.sharing.reader(got["id"]).iter_range(0, 99)) == data[:100]
    # the owner's list shows the locked link, never the key
    assert owner.sharing.list_shares()[0]["link"] == share["link"]
    assert "key" not in owner.sharing._shares()[share["id"]]


def test_link_for_one_person(owner, friend, stranger, tmp_path):
    info, data = add(owner, tmp_path, 1500, "for-you.txt")
    friend.sharing.owner_name = lambda: "Alex"
    me = friend.sharing.my_id()
    assert me["id"].startswith("shard://id/") and me["id"].endswith("#Alex") and len(me["fingerprint"]) == 19
    assert friend.sharing.my_id() == me  # stable
    contact = owner.sharing.add_contact(me["id"])
    assert contact["name"] == "Alex" and contact["fingerprint"] == me["fingerprint"]

    share = owner.sharing.create(info.id, to=contact["id"])
    assert share["protection"] == "person" and share["recipient"] == "Alex" and "#r." in share["link"]
    with pytest.raises(LinkLockedError) as e:
        stranger.sharing.open_link(share["link"])
    assert e.value.needs == "person"
    got = friend.sharing.open_link(share["link"])
    assert b"".join(friend.sharing.reader(got["id"]).iter_range(0, 1499)) == data

    with pytest.raises(SharingError, match="not both"):
        owner.sharing.create(info.id, password="long enough", to=contact["id"])
    with pytest.raises(SharingError, match="SharD ID"):
        owner.sharing.create(info.id, to="shard://id/nope")


def test_person_link_survives_new_pc_with_recovery_key(owner, friend, tmp_path):
    from app.services.encryption import MasterKey

    info, _ = add(owner, tmp_path, 900)
    share = owner.sharing.create(info.id, to=friend.sharing.my_id()["id"])
    recovery = friend.engine.keyring.primary.recovery_key()
    root = tmp_path / "friend-new-pc"
    keys = Keyring(root / "keys")  # a new PC: new primary key
    keys.add(MasterKey.from_recovery_key(recovery))
    newpc = Library(FileEngine(LocalStorageAdapter(root / "s", 2000), ManifestStore(root / "m"), 1000,
                               root / "st", retry=FAST, keyring=keys), ThumbnailCache(root / "t"))
    newpc.sharing.webhook_factory = friend.sharing.webhook_factory
    try:
        assert newpc.sharing.open_link(share["link"])["size"] == 900
    finally:
        newpc.close()


def test_old_single_file_bundles_still_open():
    key = os.urandom(32)
    v1 = {"v": 1, "share_id": "a" * 32, "name": "x.txt", "size": 1, "sha256": "0" * 64, "chunk_size": 10,
          "chunks": [], "mime": "text/plain", "thumbnail": None, "from": "", "created_at": 0, "expires_at": 1}
    b = open_bundle(key, seal_bundle(key, v1))
    assert b["v"] == 2 and b["title"] == "x.txt" and b["files"][0]["uid"] == "a" * 32


def test_extras_routes(owner, friend, tmp_path):
    a, _ = add(owner, tmp_path, 1100, "one.txt")
    b, _ = add(owner, tmp_path, 1200, "two.txt")
    oc = TestClient(create_app(owner, "t" * 32, 10**6))
    fc = TestClient(create_app(friend, "t" * 32, 10**6))
    r = oc.post("/api/shares", json={"files": [a.id, b.id], "password": "open sesame"}, headers=H)
    assert r.status_code == 201, r.text
    link = r.json()["link"]
    assert oc.post("/api/shares", json={"files": ["../x"]}, headers=H).status_code == 400

    locked = fc.post("/api/links/open", json={"link": link}, headers=H)
    assert locked.status_code == 400 and locked.headers["X-SharD-Needs"] == "password"
    opened = fc.post("/api/links/open", json={"link": link, "password": "open sesame"}, headers=H).json()
    assert opened["count"] == 2
    assert fc.get(f"/api/links/{opened['id']}/stream?i=5", headers=H).status_code == 404
    part = fc.get(f"/api/links/{opened['id']}/stream?i=1", headers={**H, "Range": "bytes=0-9"})
    assert part.status_code == 206
    saved = fc.post(f"/api/links/{opened['id']}/save", json={}, headers=H)
    assert saved.status_code == 202 and len(saved.json()["jobs"]) == 2
    one = fc.post(f"/api/links/{opened['id']}/save", json={"index": 0}, headers=H)
    assert one.status_code == 202 and one.json()["kind"] == "upload"

    me = fc.get("/api/sharing/me", headers=H).json()
    assert oc.post("/api/contacts", json={"id": me["id"], "name": "Friend"}, headers=H).status_code == 201
    assert [c["name"] for c in oc.get("/api/contacts", headers=H).json()] == ["Friend"]
    assert oc.post("/api/contacts", json={"id": "shard://id/bad-bad-bad-bad-bad"}, headers=H).status_code == 400
    assert oc.delete("/api/contacts", params={"id": me["id"]}, headers=H).status_code == 204
    assert oc.get("/api/contacts", headers=H).json() == []
