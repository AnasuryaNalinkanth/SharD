"""Folders, rename, move, trash (restore / empty) and search."""

from __future__ import annotations

import os
import time

from app.storage import StorageError
from tests.conftest import stored_files
from tests.test_api import H, _png, client, lib  # noqa: F401  (fixtures)
from tests.test_backup import connect, fake, index_channel, make_pc  # noqa: F401


def up(c, name, data=b"x" * 1500, folder=""):
    r = c.post(f"/api/files?name={name}&folder={folder}", content=data, headers=H)
    assert r.status_code == 201, r.text
    return r.json()


def mkdir(c, name, parent=""):
    r = c.post("/api/folders", json={"name": name, "parent": parent}, headers=H)
    assert r.status_code == 201, r.text
    return r.json()


def names(c, **params):
    r = c.get("/api/files", params=params, headers=H)
    assert r.status_code == 200, r.text
    return sorted(f["name"] for f in r.json())


def test_folders_nest_and_list(client):
    photos = mkdir(client, "Photos")
    trip = mkdir(client, "Trip", photos["id"])
    assert trip["path"] == "Photos/Trip" and trip["parent"] == photos["id"]
    up(client, "top.txt")
    up(client, "a.png", _png(40, 30), photos["id"])
    f = up(client, "b.txt", folder=trip["id"])
    assert f["folder_id"] == trip["id"] and f["path"] == "Photos/Trip"

    assert names(client, folder="root") == ["top.txt"]
    assert names(client, folder=photos["id"]) == ["a.png"]
    assert names(client, folder=photos["id"], recursive=1) == ["a.png", "b.txt"]
    assert names(client) == ["a.png", "b.txt", "top.txt"]  # everywhere (Photos view)
    assert [x["path"] for x in client.get("/api/folders", headers=H).json()] == ["Photos", "Photos/Trip"]


def test_bad_folder_requests(client):
    a = mkdir(client, "A")
    b = mkdir(client, "B", a["id"])
    # a folder can't go inside itself or its own subfolder
    assert client.patch(f"/api/folders/{a['id']}", json={"parent": b["id"]}, headers=H).status_code == 400
    assert client.patch(f"/api/folders/{a['id']}", json={"parent": a["id"]}, headers=H).status_code == 400
    assert client.post("/api/folders", json={"name": "x", "parent": "f" * 32}, headers=H).status_code == 404
    assert client.post("/api/files?name=x.txt&folder=" + "e" * 32, content=b"1", headers=H).status_code == 404
    assert client.get("/api/files?folder=" + "e" * 32, headers=H).status_code == 404
    client.post(f"/api/folders/{a['id']}/trash", headers=H)
    # nothing new can go into a folder in the trash
    assert client.post("/api/files?name=x.txt&folder=" + b["id"], content=b"1", headers=H).status_code == 400
    assert client.post("/api/folders", json={"name": "y", "parent": a["id"]}, headers=H).status_code == 400


def test_rename_and_move_keep_content_and_upload_time(client, lib):
    data = os.urandom(3500)
    f = up(client, "old.bin", data)
    docs = mkdir(client, "Docs")
    time.sleep(0.02)
    r = client.patch(f"/api/files/{f['id']}", json={"name": "new/../na:me.bin", "folder_id": docs["id"]}, headers=H)
    assert r.status_code == 200
    g = r.json()
    assert g["name"] == "na_me.bin" and g["folder_id"] == docs["id"]
    assert g["created_at"] == f["created_at"]
    assert client.get(f"/api/files/{f['id']}/content", headers=H).content == data
    # rename a folder: paths follow
    client.patch(f"/api/folders/{docs['id']}", json={"name": "Papers"}, headers=H)
    assert client.get(f"/api/files/{f['id']}", headers=H).json()["path"] == "Papers"
    # back to the top level
    assert client.patch(f"/api/files/{f['id']}", json={"folder_id": ""}, headers=H).json()["folder_id"] == ""


def test_trash_restore_and_empty(client, lib, tmp_path):
    keep = up(client, "keep.txt")
    gone = up(client, "gone.txt")
    pieces_before = len(stored_files(tmp_path / "s"))
    assert client.post(f"/api/files/{gone['id']}/trash", headers=H).status_code == 200
    assert names(client) == ["keep.txt"]
    assert names(client, trash=1) == ["gone.txt"]
    assert len(stored_files(tmp_path / "s")) == pieces_before  # pieces stay until emptied

    client.post(f"/api/files/{gone['id']}/restore", headers=H)
    assert names(client) == ["gone.txt", "keep.txt"] and names(client, trash=1) == []

    client.post(f"/api/files/{gone['id']}/trash", headers=H)
    r = client.post("/api/trash/empty", headers=H).json()
    assert r == {"files_deleted": 1, "folders_deleted": 0, "failed": 0}
    assert client.get(f"/api/files/{gone['id']}", headers=H).status_code == 404
    assert len(stored_files(tmp_path / "s")) < pieces_before
    assert client.get(f"/api/files/{keep['id']}/content", headers=H).status_code == 200


def test_trashed_folder_hides_and_restores_its_contents(client, tmp_path):
    a = mkdir(client, "A")
    b = mkdir(client, "B", a["id"])
    up(client, "in-a.txt", folder=a["id"])
    lone = up(client, "in-b.txt", folder=b["id"])
    up(client, "outside.txt")
    client.post(f"/api/folders/{a['id']}/trash", headers=H)
    assert names(client) == ["outside.txt"]
    assert names(client, trash=1) == []  # files come back with their folder, not alone
    folders = {f["name"]: f for f in client.get("/api/folders", headers=H).json()}
    assert folders["A"]["trashed_at"] and folders["B"]["in_trash"] and not folders["B"]["trashed_at"]

    client.post(f"/api/folders/{a['id']}/restore", headers=H)
    assert names(client) == ["in-a.txt", "in-b.txt", "outside.txt"]

    # a file trashed on its own, whose folder is then deleted, comes back at the top
    client.post(f"/api/files/{lone['id']}/trash", headers=H)
    client.post(f"/api/folders/{b['id']}/trash", headers=H)
    client.post("/api/trash/empty", headers=H)
    assert client.get(f"/api/files/{lone['id']}", headers=H).status_code == 404

    r = client.post(f"/api/folders/{a['id']}/trash", headers=H)
    assert r.status_code == 200
    assert client.post("/api/trash/empty", headers=H).json()["files_deleted"] == 1
    assert client.get("/api/folders", headers=H).json() == []
    assert names(client) == ["outside.txt"]


def test_restore_file_whose_folder_is_trashed_goes_to_top(client):
    a = mkdir(client, "A")
    f = up(client, "f.txt", folder=a["id"])
    client.post(f"/api/files/{f['id']}/trash", headers=H)
    client.post(f"/api/folders/{a['id']}/trash", headers=H)
    assert client.post(f"/api/files/{f['id']}/restore", headers=H).json()["folder_id"] == ""
    assert names(client, folder="root") == ["f.txt"]


def test_delete_folder_for_good(client, tmp_path):
    a = mkdir(client, "A")
    b = mkdir(client, "B", a["id"])
    up(client, "1.txt", folder=a["id"])
    up(client, "2.txt", folder=b["id"])
    r = client.delete(f"/api/folders/{a['id']}", headers=H).json()
    assert r == {"files_deleted": 2, "folders_deleted": 2}
    assert names(client) == [] and stored_files(tmp_path / "s") == []


def test_search_by_name_type_folder_and_date(client, lib):
    work = mkdir(client, "Work Stuff")
    up(client, "Quarterly Report.pdf", b"%PDF-1.4 x", work["id"])
    up(client, "beach.png", _png(20, 20))
    up(client, "notes.txt", b"hi", work["id"])
    up(client, "song.mp3", b"ID3....")

    assert names(client, q="report") == ["Quarterly Report.pdf"]
    assert names(client, q="REPORT quarterly") == ["Quarterly Report.pdf"]
    assert names(client, q="work") == ["Quarterly Report.pdf", "notes.txt"]  # folder path matches
    assert names(client, kind="image") == ["beach.png"]
    assert names(client, kind="document") == ["Quarterly Report.pdf", "notes.txt"]
    assert names(client, kind="audio,image") == ["beach.png", "song.mp3"]
    assert names(client, q="notes", folder="root") == []
    assert names(client, q="notes", folder=work["id"]) == ["notes.txt"]
    today = time.strftime("%Y-%m-%d", time.gmtime())
    assert len(names(client, since=today, until=today)) == 4
    assert names(client, until="2000-01-01") == []
    assert names(client, since="2999-01-01T00:00:00Z") == []
    assert client.get("/api/files?kind=bogus", headers=H).status_code == 400
    assert client.get("/api/files?since=yesterday", headers=H).status_code == 400


def test_background_upload_lands_in_folder(client, lib):
    a = mkdir(client, "A")
    r = client.post(f"/api/files?name=bg.bin&background=1&folder={a['id']}", content=b"z" * 2500, headers=H)
    assert r.status_code == 202
    lib.transfers.start()
    deadline = time.time() + 10
    while time.time() < deadline and not names(client, folder=a["id"]):
        time.sleep(0.05)
    lib.transfers.close(timeout=5)
    assert names(client, folder=a["id"]) == ["bg.bin"]


# --- the encrypted index backup follows the new structure ---------------------------


def test_new_pc_gets_folders_names_and_trash(fake, tmp_path):
    pc1, lib1 = make_pc(fake, tmp_path / "pc1")
    connect(pc1)
    trip = mkdir(pc1, "Trip")
    sub = mkdir(pc1, "Day 1", trip["id"])
    mkdir(pc1, "Empty")
    a = up(pc1, "a.png", _png(30, 30), sub["id"])
    b = up(pc1, "b.txt", b"b" * 2500)
    pc1.patch(f"/api/files/{a['id']}", json={"name": "sunset.png"}, headers=H)
    pc1.post(f"/api/files/{b['id']}/trash", headers=H)
    # one entry per file plus one for the folder table; old versions replaced
    assert len(fake.channels[index_channel(fake)]) == 3
    assert lib1.backup.status() == {"backed_up": 2, "pending": 0}
    recovery = pc1.get("/api/settings/recovery-key", headers=H).json()["recovery_key"]

    pc2, _ = make_pc(fake, tmp_path / "pc2")
    connect(pc2)
    r = pc2.post("/api/settings/restore", headers=H, json={"recovery_key": recovery}).json()
    assert r["restored"] == 2 and r["folders"] == 3
    paths = sorted(f["path"] for f in pc2.get("/api/folders", headers=H).json())
    assert paths == ["Empty", "Trip", "Trip/Day 1"]
    got = pc2.get(f"/api/files/{a['id']}", headers=H).json()
    assert got["name"] == "sunset.png" and got["path"] == "Trip/Day 1"
    assert names(pc2, trash=1) == ["b.txt"]
    assert pc2.get(f"/api/files/{a['id']}/content", headers=H).status_code == 200


def test_folders_made_before_connecting_are_backed_up(fake, tmp_path):
    pc, lib = make_pc(fake, tmp_path / "pc")
    mkdir(pc, "Made offline")
    connect(pc)  # connect runs a sync
    assert len(fake.channels[index_channel(fake)]) == 1  # the folder table
    assert lib.backup.pending() == []


def test_failed_rename_backup_is_retried_and_newest_entry_wins(fake, tmp_path):
    pc1, lib1 = make_pc(fake, tmp_path / "pc1")
    connect(pc1)
    f = up(pc1, "first.bin", b"q" * 1500)
    real_put = lib1.backup.adapter.put

    def offline(data):
        raise StorageError("offline")

    lib1.backup.adapter.put = offline
    assert pc1.patch(f"/api/files/{f['id']}", json={"name": "second.bin"}, headers=H).status_code == 200
    assert lib1.backup.status()["pending"] == 1  # the entry is out of date
    lib1.backup.adapter.put = real_put
    real_delete = lib1.backup.adapter.delete
    lib1.backup.adapter.delete = offline  # the stale copy can't be removed either
    assert lib1.backup.sync() == 1
    lib1.backup.adapter.delete = real_delete
    assert lib1.backup.status()["pending"] == 0
    assert len(fake.channels[index_channel(fake)]) == 2  # old + new copy

    recovery = pc1.get("/api/settings/recovery-key", headers=H).json()["recovery_key"]
    pc2, _ = make_pc(fake, tmp_path / "pc2")
    connect(pc2)
    pc2.post("/api/settings/restore", headers=H, json={"recovery_key": recovery})
    assert names(pc2) == ["second.bin"]


def test_empty_trash_removes_backup_entries(fake, tmp_path):
    pc, lib = make_pc(fake, tmp_path / "pc")
    connect(pc)
    a = mkdir(pc, "A")
    up(pc, "x.bin", b"x" * 2500, a["id"])
    pc.post(f"/api/folders/{a['id']}/trash", headers=H)
    pc.post("/api/trash/empty", headers=H)
    msgs = fake.channels[index_channel(fake)]
    assert len(msgs) == 1  # just the (now empty) folder table
    assert all(not m for cid, m in fake.channels.items() if cid != index_channel(fake))
