"""Folder sync: a folder on this PC backed up into SharD, one way."""

from __future__ import annotations

import os
import time

import pytest

from app.services import folder_sync
from app.services.folder_sync import SyncError
from tests.test_api import H, client, lib  # noqa: F401  (fixtures)


@pytest.fixture
def pc(tmp_path_factory):
    """Folders "on the PC", outside the library's data folder."""
    return tmp_path_factory.mktemp("pc")


def write(path, data: bytes, age: float = 60):
    """Write a file that looks finished (modified ``age`` seconds ago)."""
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)
    t = time.time() - age
    os.utime(path, (t, t))


def by_path(lib):
    return {(f.path, f.name): f for f in lib.search()}


def scan(lib, sid):
    r = lib.sync.scan(sid)
    assert lib.transfers.wait_idle(10)
    return r


def test_sync_uploads_updates_and_trashes(lib, tmp_path, pc):
    src = pc / "Camera"
    write(src / "a.txt", b"A" * 1500)
    write(src / "trip" / "b.txt", b"B" * 10)
    write(src / "trip" / "deep" / "c.txt", b"C")
    write(src / "desktop.ini", b"skip me")
    write(src / "~$draft.docx", b"office lock file")
    s = lib.sync.add(str(src))
    assert s["name"] == "Camera" and not s["paused"]

    assert scan(lib, s["id"]) == {"uploaded": 3, "trashed": 0}
    files = by_path(lib)
    assert set(files) == {("Camera", "a.txt"), ("Camera/trip", "b.txt"), ("Camera/trip/deep", "c.txt")}
    assert lib.restore_to(files[("Camera", "a.txt")].id, tmp_path / "a.out").read_bytes() == b"A" * 1500

    # nothing changed: nothing uploaded
    assert scan(lib, s["id"]) == {"uploaded": 0, "trashed": 0}

    # a change becomes a new version; a deletion goes to the trash
    write(src / "a.txt", b"A2", age=30)
    (src / "trip" / "b.txt").unlink()
    assert scan(lib, s["id"]) == {"uploaded": 1, "trashed": 1}
    files = by_path(lib)
    a = files[("Camera", "a.txt")]
    assert a.size == 2 and a.versions == 1
    assert ("Camera/trip", "b.txt") not in files
    assert [f.name for f in lib.search(trash=True)] == ["b.txt"]
    st = lib.sync.get(s["id"])
    assert st["files"] == 2 and st["error"] is None and st["events"][0]["what"] in ("updated", "trashed")


def test_file_being_written_waits(lib, tmp_path, pc):
    src = pc / "Docs"
    write(src / "new.txt", b"x", age=0)  # just written
    s = lib.sync.add(str(src))
    assert scan(lib, s["id"])["uploaded"] == 0
    write(src / "new.txt", b"x", age=60)
    assert scan(lib, s["id"])["uploaded"] == 1


def test_catch_up_after_restart(lib, tmp_path, pc):
    src = pc / "Music"
    write(src / "one.mp3", b"1" * 100)
    s = lib.sync.add(str(src))
    scan(lib, s["id"])
    # app closed; files change meanwhile; a new FolderSync reads sync.json
    write(src / "two.mp3", b"2" * 100)
    (src / "one.mp3").unlink()
    again = folder_sync.FolderSync(lib, lib.sync.path.parent)
    lib.sync = again
    assert scan(lib, s["id"]) == {"uploaded": 1, "trashed": 1}
    assert [f.name for f in lib.search()] == ["two.mp3"]


def test_pause_remove_and_bad_folders(lib, tmp_path, pc):
    src = pc / "P"
    write(src / "x.txt", b"x")
    s = lib.sync.add(str(src))
    lib.sync.set_paused(s["id"], True)
    assert lib.sync.scan_all() == {"uploaded": 0, "trashed": 0}
    lib.sync.set_paused(s["id"], False)
    assert lib.sync.scan_all()["uploaded"] == 1
    assert lib.transfers.wait_idle(10)

    with pytest.raises(SyncError, match="exists"):
        lib.sync.add(str(pc / "nope"))
    with pytest.raises(SyncError, match="overlaps"):
        lib.sync.add(str(src / "sub" if (src / "sub").mkdir() is None else src))
    with pytest.raises(SyncError, match="own data"):
        lib.sync.add(str(lib.sync.path.parent))

    lib.sync.remove(s["id"])
    assert lib.sync.list() == []
    assert [f.name for f in lib.search()] == ["x.txt"]  # kept in SharD


def test_missing_folder_and_trashed_target_are_reported(lib, tmp_path, pc):
    src = pc / "Gone"
    write(src / "x.txt", b"x")
    s = lib.sync.add(str(src))
    scan(lib, s["id"])
    lib.trash_folder(s["folder_id"])
    write(src / "y.txt", b"y")
    lib.sync.scan(s["id"])
    assert "trash" in lib.sync.get(s["id"])["error"]

    for p in src.iterdir():
        p.unlink()
    src.rmdir()
    lib.sync.scan(s["id"])
    assert "can't be found" in lib.sync.get(s["id"])["error"]


def test_sync_routes(client, lib, tmp_path, pc):
    src = pc / "Routes"
    write(src / "r.txt", b"r")
    r = client.post("/api/sync", json={"path": str(src)}, headers=H)
    assert r.status_code == 201, r.text
    sid = r.json()["id"]
    assert client.post("/api/sync", json={"path": "relative/path"}, headers=H).status_code == 400
    run = client.post(f"/api/sync/{sid}/run", headers=H).json()
    assert run["uploaded"] == 1 and run["folder"]["files"] == 1
    assert client.patch(f"/api/sync/{sid}", json={"paused": True}, headers=H).json()["paused"] is True
    assert [x["id"] for x in client.get("/api/sync", headers=H).json()] == [sid]
    assert client.delete(f"/api/sync/{sid}", headers=H).status_code == 204
    assert client.delete(f"/api/sync/{sid}", headers=H).status_code == 404
    assert lib.transfers.wait_idle(10)
