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


def test_debounce_waits_for_quiet_but_not_forever(lib):
    sync, D, M = lib.sync, folder_sync.DEBOUNCE, folder_sync.MAX_DELAY
    sync.changed("a", at=100.0)
    sync.changed("a", at=101.0)
    assert sync.due(101.0 + D - 0.1) == ([], 101.0 + D)
    assert sync.due(101.0 + D)[0] == ["a"]
    assert sync.due(1000.0) == ([], None)  # taken once
    # a folder that never goes quiet is still scanned MAX_DELAY after its first change
    for t in range(0, int(M) + 1):
        sync.changed("busy", at=float(t))
    assert sync.due(M)[0] == ["busy"]


def test_pause_all(lib, pc):
    src = pc / "All"
    write(src / "x.txt", b"x")
    s = lib.sync.add(str(src))
    lib.sync.set_paused_all(True)
    assert lib.sync.paused_all and lib.sync.scan_all() == {"uploaded": 0, "trashed": 0}
    again = folder_sync.FolderSync(lib, lib.sync.path.parent)  # remembered across restarts
    assert again.paused_all
    lib.sync.set_paused_all(False)
    assert lib.sync.scan_all()["uploaded"] == 1
    assert lib.transfers.wait_idle(10)
    assert lib.sync.get(s["id"])["files"] == 1


def test_watcher_syncs_changes_without_waiting_for_the_periodic_scan(lib, pc, monkeypatch):
    pytest.importorskip("watchdog")
    monkeypatch.setattr(folder_sync, "DEBOUNCE", 0.3)
    src = pc / "Live"
    src.mkdir()
    s = lib.sync.add(str(src))
    lib.sync.interval = 3600  # only the watcher can trigger the second scan
    lib.sync.start()
    try:
        deadline = time.time() + 10
        while lib.sync.get(s["id"])["last_scan_at"] is None and time.time() < deadline:
            time.sleep(0.05)  # first full scan done
        assert s["id"] in lib.sync._watches
        write(src / "new.txt", b"hello")
        while lib.sync.get(s["id"])["files"] == 0 and time.time() < deadline:
            time.sleep(0.05)
        assert lib.sync.get(s["id"])["files"] == 1
        assert lib.transfers.wait_idle(10)
        assert [f.name for f in lib.search()] == ["new.txt"]
        lib.sync.set_paused(s["id"], True)
        while s["id"] in lib.sync._watches and time.time() < deadline:
            time.sleep(0.05)
        assert s["id"] not in lib.sync._watches  # paused folders are not watched
    finally:
        lib.sync.stop()


def test_pause_all_route(client, lib):
    assert client.get("/api/sync/state", headers=H).json() == {"paused": False}
    assert client.put("/api/sync/state", json={"paused": True}, headers=H).json() == {"paused": True}
    assert lib.sync.paused_all


def test_sync_start_pause_and_stop_are_in_the_activity_log(tmp_path):
    from tests.test_activity import _lib

    lib = _lib(tmp_path / "data")
    folder = tmp_path / "Pictures"
    folder.mkdir()
    s = lib.sync.add(str(folder))
    lib.sync.set_paused(s["id"], True)
    lib.sync.set_paused(s["id"], True)  # no change, no entry
    lib.sync.remove(s["id"])
    lib.sync.stop()
    types = [e["type"] for e in lib.activity.query()["entries"]]
    assert types == ["sync_stopped", "sync_paused", "sync_started"]
