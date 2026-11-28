"""Activity log: encrypted local storage, filters, API, backup and restore."""

from __future__ import annotations

import base64
from datetime import datetime

import pytest
from fastapi.testclient import TestClient

from app.main import create_app
from app.services import activity as act
from app.services.activity import ActivityLog, human_size
from app.services.encryption import Keyring
from app.services.engine import FileEngine
from app.services.library import Library
from app.services.manifest_store import ManifestStore
from app.services.retry import RetryPolicy
from app.services.thumbnails import ThumbnailCache
from app.storage import LocalStorageAdapter
from tests.test_backup import H, connect, fake, make_pc  # noqa: F401


@pytest.fixture
def keyring(tmp_path):
    return Keyring(tmp_path / "keys")


def test_entries_are_encrypted_on_disk(tmp_path, keyring):
    log = ActivityLog(tmp_path / "a", lambda: keyring)
    log.record("upload", "Uploaded 'Tax return 2025.pdf' (2 MB)", files=["x"])
    raw = (tmp_path / "a" / "activity.log").read_bytes()
    assert b"Tax return" not in raw and b"Tax return" not in base64.b64decode(raw.strip())
    assert base64.b64decode(raw.strip()).startswith(b"SHDA1" + keyring.primary.key_id.encode())
    [e] = log.query()["entries"]
    assert e["text"] == "Uploaded 'Tax return 2025.pdf' (2 MB)" and e["category"] == "files"
    # another PC without the key can't read it
    other = ActivityLog(tmp_path / "a", lambda: Keyring(tmp_path / "other-keys"))
    out = other.query()
    assert out["entries"] == [] and out["unreadable"] == 1


def test_filters_newest_first_and_paging(tmp_path, keyring):
    now = [datetime(2026, 12, 1, 10).timestamp()]
    log = ActivityLog(tmp_path / "a", lambda: keyring, now=lambda: now[0])
    log.record("sign_in", "Signed in with Discord as Ana")
    now[0] += 86_400
    log.record("upload", "Uploaded 'a.jpg' (1 MB)")
    now[0] += 60
    log.record("share_created", "Shared 'Trip photos' with a password, expires Dec 5")
    out = log.query()
    assert [e["type"] for e in out["entries"]] == ["share_created", "upload", "sign_in"]
    assert [e["type"] for e in log.query(categories={"sharing", "account"})["entries"]] == ["share_created", "sign_in"]
    assert [e["type"] for e in log.query(types={"upload"})["entries"]] == ["upload"]
    day1 = datetime(2026, 12, 1).timestamp()
    assert [e["type"] for e in log.query(until=day1 + 86_399)["entries"]] == ["sign_in"]
    assert [e["type"] for e in log.query(since=day1 + 86_400)["entries"]] == ["share_created", "upload"]
    assert [e["type"] for e in log.query(q="trip")["entries"]] == ["share_created"]
    page = log.query(limit=1)
    assert page["more"] and page["total"] == 3
    older = log.query(limit=5, before=page["entries"][0]["at"])
    assert [e["type"] for e in older["entries"]] == ["upload", "sign_in"]
    with pytest.raises(ValueError):
        log.record("made_up", "x")


def test_log_is_capped_by_rotation(tmp_path, keyring, monkeypatch):
    monkeypatch.setattr(act, "SEGMENT", 5)
    monkeypatch.setattr(act, "MAX_ENTRIES", 10)
    log = ActivityLog(tmp_path / "a", lambda: keyring)
    for i in range(23):
        log.record("upload", f"Uploaded {i}")
    texts = [e["text"] for e in log.entries()]
    assert len(texts) <= 10 and texts[-1] == "Uploaded 22" and "Uploaded 0" not in texts
    assert (tmp_path / "a" / "activity.1.log").is_file()
    # a fresh object picks up the line count and keeps rotating
    log2 = ActivityLog(tmp_path / "a", lambda: keyring)
    log2.record("upload", "Uploaded 23")
    assert log2.entries()[-1]["text"] == "Uploaded 23" and len(log2.entries()) <= 10


def test_merge_and_reseal(tmp_path, keyring):
    a = ActivityLog(tmp_path / "a", lambda: keyring)
    a.record("upload", "one")
    b = ActivityLog(tmp_path / "b", lambda: keyring)
    b.record("upload", "two")
    assert a.merge(b.export()) == 1
    assert a.merge(b.export()) == 0  # nothing twice
    assert [e["text"] for e in a.entries()] == ["one", "two"]
    from app.services.encryption import MasterKey

    new = keyring.add(MasterKey.generate())
    assert a.reseal(new) == 2 and a.sealed_with() == {new.key_id}


def test_human_size():
    assert human_size(1) == "1 byte" and human_size(1500) == "1.5 KB" and human_size(2_000_000) == "2 MB"


def _lib(tmp_path):
    engine = FileEngine(LocalStorageAdapter(tmp_path / "s", 2000), ManifestStore(tmp_path / "m"), 1000,
                        tmp_path / "staging", retry=RetryPolicy(attempts=2, base_delay=0),
                        keyring=Keyring(tmp_path / "keys"))
    return Library(engine, ThumbnailCache(tmp_path / "thumbs"))


def test_api_logs_file_actions_in_plain_language(tmp_path):
    lib = _lib(tmp_path)
    c = TestClient(create_app(lib, "t" * 32, 100_000))
    f = c.post("/api/files?name=Trip.jpg", content=b"x" * 1500, headers=H).json()
    c.get(f"/api/files/{f['id']}/content?download=1", headers=H)
    c.post(f"/api/files/{f['id']}/trash", headers=H)
    c.post(f"/api/files/{f['id']}/restore", headers=H)
    g = c.post("/api/files?name=b.txt", content=b"y" * 10, headers=H).json()
    c.post("/api/bulk", headers=H, json={"action": "trash", "files": [f["id"], g["id"]]})
    c.post("/api/trash/empty", headers=H)
    out = c.get("/api/activity", headers=H).json()
    texts = [e["text"] for e in out["entries"]]
    assert texts == [
        "Emptied the trash: 2 files deleted for good",
        "Moved 2 files to the trash",
        "Uploaded 'b.txt' (10 bytes)",
        "Restored 'Trip.jpg' from the trash",
        "Moved 'Trip.jpg' to the trash",
        "Downloaded 'Trip.jpg' (1.5 KB)",
        "Uploaded 'Trip.jpg' (1.5 KB)",
    ]
    assert out["categories"][0] == "account"
    only = c.get("/api/activity?type=upload,download", headers=H).json()["entries"]
    assert {e["type"] for e in only} == {"upload", "download"}
    today = datetime.now().strftime("%Y-%m-%d")
    assert len(c.get(f"/api/activity?since={today}&until={today}", headers=H).json()["entries"]) == 7
    assert c.get("/api/activity?since=2001-01-01&until=2001-01-02", headers=H).json()["entries"] == []
    assert c.get("/api/activity?type=nope", headers=H).status_code == 400
    assert c.get("/api/activity?since=yesterday", headers=H).status_code == 400


def test_background_upload_logged_but_folder_sync_uploads_are_not(tmp_path):
    lib = _lib(tmp_path)
    c = TestClient(create_app(lib, "t" * 32, 100_000))
    c.post("/api/files?name=one.bin&background=1", content=b"z" * 2500, headers=H)
    job_id, tmp = lib.transfers.new_upload_path()
    tmp.write_bytes(b"synced")
    lib.transfers.upload(job_id, tmp, "synced.bin", 6, origin="sync")
    assert lib.transfers.wait_idle()
    texts = [e["text"] for e in lib.activity.query()["entries"]]
    assert texts == ["Uploaded 'one.bin' (2.5 KB)"]


def test_activity_restores_on_a_new_pc(fake, tmp_path):  # noqa: F811
    pc1, lib1 = make_pc(fake, tmp_path / "pc1")
    connect(pc1)
    pc1.post("/api/files?name=holiday.png", content=b"p" * 1200, headers=H)
    lib1.flush_activity_backup()
    recovery = pc1.get("/api/settings/recovery-key", headers=H).json()["recovery_key"]
    lib1.flush_activity_backup()

    pc2, lib2 = make_pc(fake, tmp_path / "pc2")
    connect(pc2)
    r = pc2.post("/api/settings/restore", headers=H, json={"recovery_key": recovery}).json()
    assert r["restored"] == 1
    texts = [e["text"] for e in pc2.get("/api/activity", headers=H).json()["entries"]]
    assert "Uploaded 'holiday.png' (1.2 KB)" in texts
    assert "Connected your Discord bot to 'SharD'" in texts
    assert texts[0].startswith("Restored the file list from Discord: 1 file brought back")
    assert texts.count("Uploaded 'holiday.png' (1.2 KB)") == 1
