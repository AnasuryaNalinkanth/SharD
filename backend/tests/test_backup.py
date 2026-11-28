"""File-list backup to Discord and restoring the library on a new PC."""

from __future__ import annotations

import pytest
from fastapi.testclient import TestClient

from app.api.settings import build_settings_router
from app.main import create_app
from app.services.encryption import Keyring
from app.services.engine import FileEngine
from app.services.library import Library
from app.services.manifest_store import ManifestStore
from app.services.retry import RetryPolicy
from app.services.thumbnails import ThumbnailCache
from app.storage import LocalStorageAdapter
from app.storage.discord import DiscordSetup, DiscordStorageAdapter
from tests.fake_discord import GUILD_ID, TOKEN, FakeDiscord
from tests.test_api import _png

H = {"X-SharD-Token": "t" * 32}
FAST = RetryPolicy(attempts=2, base_delay=0)


def make_pc(fake: FakeDiscord, root):
    """One SharD install with its own data folder, sharing the fake Discord."""
    lib = Library(
        FileEngine(LocalStorageAdapter(root / "s", 20_000_000), ManifestStore(root / "m"),
                   1000, root / "st", retry=FAST, keyring=Keyring(root / "keys")),
        ThumbnailCache(root / "t"),
    )
    fake.libs = [*getattr(fake, "libs", []), lib]
    app = create_app(lib, "t" * 32, 10**6)
    app.include_router(build_settings_router(
        lib, root / "config.json",
        make_setup=lambda tok: DiscordSetup(tok, client=fake.api()),
        make_adapter=lambda tok, ch: DiscordStorageAdapter(tok, ch, client=fake.api(), cdn_client=fake.cdn()),
    ))
    return TestClient(app), lib


def connect(client):
    r = client.post("/api/settings/discord/connect", headers=H,
                    json={"bot_token": TOKEN, "server_id": GUILD_ID, "server_name": "SharD"})
    assert r.status_code == 200, r.text
    return r.json()


@pytest.fixture
def fake():
    return FakeDiscord()


def index_channel(fake):
    return next(c["id"] for c in fake.guild_channels if c["name"] == "shard-index")


def index_len(fake):
    """Entries in #shard-index, not counting the activity log's own entry."""
    from app.services.backup import ACTIVITY_KEY

    ch = index_channel(fake)
    activity = {lib.backup._load_refs().get(ACTIVITY_KEY) for lib in getattr(fake, "libs", []) if lib.backup}
    return sum(1 for m in fake.channels[ch] if f"{ch}:{m['id']}" not in activity)


def test_new_pc_restores_library_with_recovery_key(fake, tmp_path):
    pc1, lib1 = make_pc(fake, tmp_path / "pc1")
    connect(pc1)
    photo = _png(640, 480)
    doc = b"report " * 900
    a = pc1.post("/api/files?name=holiday.png", content=photo, headers=H).json()
    b = pc1.post("/api/files?name=report.txt", content=doc, headers=H).json()
    assert index_len(fake) == 2
    status = pc1.get("/api/settings/storage", headers=H).json()
    assert status["encrypted"] and status["backup"] == {"backed_up": 2, "pending": 0}
    recovery = pc1.get("/api/settings/recovery-key", headers=H).json()["recovery_key"]

    pc2, lib2 = make_pc(fake, tmp_path / "pc2")  # fresh install, different key
    assert connect(pc2)["restored"] == 0  # it can't read pc1's entries yet
    r = pc2.post("/api/settings/restore", headers=H, json={"recovery_key": "nonsense"})
    assert r.status_code == 400
    r = pc2.post("/api/settings/restore", headers=H, json={"recovery_key": recovery}).json()
    assert r["restored"] == 2 and r["unreadable"] == 0

    files = {f["name"]: f for f in pc2.get("/api/files", headers=H).json()}
    assert files["holiday.png"]["has_thumbnail"] and files["holiday.png"]["created_at"] == a["created_at"]
    assert pc2.get(f"/api/files/{a['id']}/content", headers=H).content == photo
    assert pc2.get(f"/api/files/{b['id']}/content", headers=H).content == doc
    # restoring twice doesn't duplicate
    again = pc2.post("/api/settings/restore", headers=H, json={}).json()
    assert again["restored"] == 0 and again["already_here"] == 2


def test_delete_removes_backup_entry(fake, tmp_path):
    pc, lib = make_pc(fake, tmp_path / "pc")
    connect(pc)
    f = pc.post("/api/files?name=x.bin", content=b"x" * 2500, headers=H).json()
    assert index_len(fake) == 1
    pc.delete(f"/api/files/{f['id']}", headers=H)
    assert index_len(fake) == 0
    assert all(not msgs for cid, msgs in fake.channels.items() if cid != index_channel(fake))


def test_failed_backup_does_not_fail_upload_and_sync_catches_up(fake, tmp_path):
    pc, lib = make_pc(fake, tmp_path / "pc")
    connect(pc)
    real_put = lib.backup.adapter.put
    lib.backup.adapter.put = lambda data: (_ for _ in ()).throw(
        __import__("app.storage", fromlist=["StorageError"]).StorageError("offline"))
    f = pc.post("/api/files?name=y.bin", content=b"y" * 1500, headers=H)
    assert f.status_code == 201
    assert lib.backup.status() == {"backed_up": 0, "pending": 1}
    lib.backup.adapter.put = real_put
    assert lib.backup.sync() in (1, 2)  # + the activity log entry
    assert lib.backup.status() == {"backed_up": 1, "pending": 0}


def test_local_files_are_not_backed_up(fake, tmp_path):
    pc, lib = make_pc(fake, tmp_path / "pc")
    pc.post("/api/files?name=local.bin", content=b"l" * 100, headers=H)
    connect(pc)
    assert lib.backup.status() == {"backed_up": 0, "pending": 0}


def test_backup_entries_are_encrypted(fake, tmp_path):
    pc, lib = make_pc(fake, tmp_path / "pc")
    connect(pc)
    pc.post("/api/files?name=very-private-name.txt", content=b"hello", headers=H)
    for blob in fake.blobs.values():
        assert b"very-private-name" not in blob and b"hello" not in blob


def test_recovery_key_needs_app_token(fake, tmp_path):
    pc, _ = make_pc(fake, tmp_path / "pc")
    assert pc.get("/api/settings/recovery-key").status_code == 401
