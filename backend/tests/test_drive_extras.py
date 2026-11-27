"""Drive usability: stars, recents, usage meter, bulk actions, zip download
and version history."""

from __future__ import annotations

import zipfile

from tests.test_api import H, client, lib  # noqa: F401  (fixtures)
from tests.test_file_management import mkdir, names, up


def test_star_and_starred_filter(client):
    a = up(client, "a.txt")
    up(client, "b.txt")
    r = client.post(f"/api/files/{a['id']}/star", json={"starred": True}, headers=H)
    assert r.status_code == 200 and r.json()["starred"] is True
    assert names(client, starred=1) == ["a.txt"]
    client.post(f"/api/files/{a['id']}/star", json={"starred": False}, headers=H)
    assert names(client, starred=1) == []


def test_recents_follow_opening(client):
    a = up(client, "a.txt")
    b = up(client, "b.txt")
    rec = client.get("/api/recent", headers=H).json()
    assert {r["id"] for r in rec} == {a["id"], b["id"]}
    assert all(r["recent_reason"] == "uploaded" for r in rec)
    assert client.post(f"/api/files/{a['id']}/opened", headers=H).status_code == 204
    rec = client.get("/api/recent", headers=H).json()
    assert rec[0]["id"] == a["id"] and rec[0]["recent_reason"] == "opened"
    client.delete(f"/api/files/{a['id']}", headers=H)
    assert [r["id"] for r in client.get("/api/recent", headers=H).json()] == [b["id"]]


def test_usage_splits_by_state_kind_and_place(client):
    up(client, "a.txt", b"x" * 1000)
    t = up(client, "b.bin", b"y" * 500)
    up(client, "a.txt", b"z" * 300)  # new version: the 1000-byte copy is now a version
    client.post(f"/api/files/{t['id']}/trash", headers=H)
    u = client.get("/api/storage/usage", headers=H).json()
    assert (u["files"], u["versions"], u["trash"], u["total"]) == (300, 1000, 500, 1800)
    assert u["by_kind"] == {"document": 300}
    assert u["places"] == [{"provider": "local", "channel_id": "", "bytes": 1800, "files": 3}]
    assert u["disk"]["free"] > 0 and u["file_count"] == 2


def test_bulk_move_star_trash_restore_delete(client, lib):
    dest = mkdir(client, "Dest")
    sub = mkdir(client, "Sub")
    a, b = up(client, "a.txt"), up(client, "b.txt")
    r = client.post("/api/bulk", json={"action": "move", "files": [a["id"], b["id"]], "folders": [sub["id"]],
                                       "folder_id": dest["id"]}, headers=H).json()
    assert r == {"done": 3, "failed": []}
    assert names(client, folder=dest["id"]) == ["a.txt", "b.txt"]
    assert [f["path"] for f in client.get("/api/folders", headers=H).json()] == ["Dest", "Dest/Sub"]

    assert client.post("/api/bulk", json={"action": "star", "files": [a["id"], "f" * 32]}, headers=H).json() == {
        "done": 1, "failed": [{"id": "f" * 32, "error": "Not found"}]}
    assert client.post("/api/bulk", json={"action": "star", "folders": [sub["id"]]}, headers=H).status_code == 400

    client.post("/api/bulk", json={"action": "trash", "files": [a["id"], b["id"]]}, headers=H)
    assert names(client, trash=1) == ["a.txt", "b.txt"]
    client.post("/api/bulk", json={"action": "restore", "files": [a["id"]]}, headers=H)
    assert names(client, trash=1) == ["b.txt"]
    r = client.post("/api/bulk", json={"action": "delete", "files": [b["id"]], "folders": [dest["id"]]}, headers=H)
    assert r.json()["failed"] == []
    assert names(client) == [] and client.get("/api/folders", headers=H).json() == []
    assert client.post("/api/bulk", json={"action": "nuke", "files": []}, headers=H).status_code == 422
    assert client.post("/api/bulk", json={"action": "trash", "files": ["../x"]}, headers=H).status_code == 400


def test_zip_job_saves_folder_and_files(client, lib, tmp_path):
    top = mkdir(client, "Trip")
    inner = mkdir(client, "Day 1", top["id"])
    up(client, "a.txt", b"A" * 1500, top["id"])
    up(client, "b.txt", b"B" * 10, inner["id"])
    gone = up(client, "gone.txt", b"G", inner["id"])
    client.post(f"/api/files/{gone['id']}/trash", headers=H)
    loose = up(client, "a.txt", b"L" * 5)  # same name as one in the folder: renamed inside the zip
    items = lib.zip_items([loose["id"]], [top["id"]])
    assert sorted(arc for _, arc in items) == ["Trip/Day 1/b.txt", "Trip/a.txt", "a.txt"]
    dest = tmp_path / "out" / "trip.zip"
    job = lib.transfers.zip(items, dest, "trip.zip")
    assert job["kind"] == "zip" and job["size"] == 1515
    assert lib.transfers.wait_idle()
    assert lib.transfers.get(job["id"])["state"] == "done"
    with zipfile.ZipFile(dest) as zf:
        assert zf.read("Trip/a.txt") == b"A" * 1500
        assert zf.read("Trip/Day 1/b.txt") == b"B" * 10
        assert zf.read("a.txt") == b"L" * 5
    assert not list(lib.transfers.root.glob("*.part")) and not list(lib.transfers.root.glob("*.item"))


def test_zip_names_made_unique(client, lib):
    a = up(client, "x.txt")
    f = mkdir(client, "F")
    b = up(client, "x.txt", folder=f["id"])
    items = lib.zip_items([a["id"], b["id"]], [])
    assert [arc for _, arc in items] == ["x.txt", "x (2).txt"]


def test_reupload_keeps_versions_and_restore_swaps(client, lib):
    folder = mkdir(client, "Docs")
    v1 = up(client, "Report.txt", b"one" * 400, folder["id"])
    client.post(f"/api/files/{v1['id']}/star", json={"starred": True}, headers=H)
    other = up(client, "report.txt", b"elsewhere")  # another folder: not a version
    v2 = up(client, "report.txt", b"two" * 400, folder["id"])
    assert v2["versions"] == 1 or client.get(f"/api/files/{v2['id']}", headers=H).json()["versions"] == 1
    cur = client.get(f"/api/files/{v2['id']}", headers=H).json()
    assert cur["starred"] is True  # the star moves to the new copy
    assert sorted(f["id"] for f in client.get("/api/files", headers=H).json()) == sorted([v2["id"], other["id"]])
    vs = client.get(f"/api/files/{v2['id']}/versions", headers=H).json()
    assert [v["id"] for v in vs] == [v1["id"]] and vs[0]["version_of"] == v2["id"]
    # an older copy can be opened, but not moved or starred
    assert client.get(f"/api/files/{v1['id']}/content", headers=H).content == b"one" * 400
    assert client.patch(f"/api/files/{v1['id']}", json={"name": "z"}, headers=H).status_code == 400
    assert client.post(f"/api/files/{v1['id']}/trash", headers=H).status_code == 400

    v3 = up(client, "report.txt", b"three", folder["id"])
    assert [v["id"] for v in client.get(f"/api/files/{v3['id']}/versions", headers=H).json()] == [v2["id"], v1["id"]]

    r = client.post(f"/api/versions/{v1['id']}/restore", headers=H)
    assert r.status_code == 200 and r.json()["version_of"] == "" and r.json()["name"] == "report.txt"
    assert r.json()["folder_id"] == folder["id"] and r.json()["starred"] is True
    assert {v["id"] for v in client.get(f"/api/files/{v1['id']}/versions", headers=H).json()} == {v2["id"], v3["id"]}
    assert names(client, folder=folder["id"]) == ["report.txt"]

    # deleting the current file deletes its history; trash keeps it
    client.post(f"/api/files/{v1['id']}/trash", headers=H)
    assert names(client, trash=1) == ["report.txt"]
    client.post("/api/trash/empty", headers=H)
    assert sorted(lib.engine.store.ids()) == [other["id"]]


def test_versions_capped(client, lib, monkeypatch):
    import app.services.library as library_mod

    monkeypatch.setattr(library_mod, "MAX_VERSIONS", 2)
    ids = [up(client, "n.txt", str(i).encode() * 10)["id"] for i in range(5)]
    assert [v["id"] for v in client.get(f"/api/files/{ids[-1]}/versions", headers=H).json()] == [ids[3], ids[2]]
    assert len(lib.engine.store.ids()) == 3


def test_trashed_same_name_is_not_superseded(client):
    a = up(client, "x.txt")
    client.post(f"/api/files/{a['id']}/trash", headers=H)
    b = up(client, "x.txt")
    assert client.get(f"/api/files/{b['id']}", headers=H).json()["versions"] == 0
    assert names(client, trash=1) == ["x.txt"]


def test_copy_for_player(client, lib, tmp_path):
    import os
    import time

    import pytest

    v = up(client, "film.mkv", b"M" * 2500)
    doc = up(client, "run.bat", b"echo hi")
    out = tmp_path / "open"
    out.mkdir()
    stale = out / "old.avi"
    stale.write_bytes(b"x")
    os.utime(stale, (time.time() - 3 * 86400,) * 2)
    path = lib.copy_for_player(v["id"], out)
    assert path.read_bytes() == b"M" * 2500 and path.name.endswith("film.mkv")
    assert not stale.exists()
    assert lib.copy_for_player(v["id"], out) == path  # reused, not rebuilt
    with pytest.raises(ValueError, match="Only videos"):
        lib.copy_for_player(doc["id"], out)
