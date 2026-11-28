"""Change encryption key: re-wrap file keys, re-upload the backup, retire the old key."""

from __future__ import annotations

import json

import pytest
from fastapi.testclient import TestClient

from app.main import create_app
from app.services.encryption import Keyring, MasterKey
from app.services.engine import FileEngine
from app.services.library import Library
from app.services.manifest_store import ManifestStore
from app.services.rekey import KeyChange
from app.services.retry import RetryPolicy
from app.services.thumbnails import ThumbnailCache
from app.storage import LocalStorageAdapter
from app.storage.base import StorageError
from tests.test_backup import H, connect, fake, index_channel, make_pc  # noqa: F401


def _lib(tmp_path):
    engine = FileEngine(LocalStorageAdapter(tmp_path / "s", 2000), ManifestStore(tmp_path / "m"), 1000,
                        tmp_path / "staging", retry=RetryPolicy(attempts=2, base_delay=0),
                        keyring=Keyring(tmp_path / "keys"))
    lib = Library(engine, ThumbnailCache(tmp_path / "thumbs"))
    return lib, TestClient(create_app(lib, "t" * 32, 100_000))


def _change(c, lib, full=False):
    new = c.post("/api/security/key/new", headers=H).json()
    r = c.post("/api/security/key/change", headers=H, json={"confirm": new["recovery_key"][-4:], "full": full})
    assert r.status_code == 202, r.text
    assert lib.key_change.wait(30)
    status = c.get("/api/security/key", headers=H).json()
    assert status["state"] == "idle", status
    return new


def test_change_key_rewraps_without_reuploading(tmp_path):
    lib, c = _lib(tmp_path)
    data = {n: bytes([i]) * (900 + 700 * i) for i, n in enumerate(["a.bin", "b.bin", "c.bin"])}
    ids = {n: c.post(f"/api/files?name={n}", content=d, headers=H).json()["id"] for n, d in data.items()}
    old = lib.engine.keyring.primary
    old_recovery = old.recovery_key()
    before = {fid: [ch.storage_ref for ch in m.chunks] for fid, m in lib.engine.store.items()}
    created = {fid: lib.get(fid).created_at for fid in ids.values()}

    new = _change(c, lib)

    kr = lib.engine.keyring
    assert kr.primary.key_id == new["key_id"] != old.key_id
    assert [k.key_id for k in kr.all()] == [new["key_id"]]  # old key gone from this PC
    assert not (tmp_path / "keys" / f"{old.key_id}.key").exists()
    assert Keyring(tmp_path / "keys").primary.key_id == new["key_id"]  # survives a restart
    for fid, m in lib.engine.store.items():
        assert m.key_ref == f"master:{new['key_id']}"
        assert [ch.storage_ref for ch in m.chunks] == before[fid]  # no piece uploaded again
        assert lib.get(fid).created_at == created[fid]
    for n, fid in ids.items():
        assert c.get(f"/api/files/{fid}/content", headers=H).content == data[n]
    # the old recovery key opens none of the file keys any more
    oldkey = MasterKey.from_recovery_key(old_recovery)
    from app.services.encryption import FileCipher
    from app.services.integrity import ManifestError

    m = lib.engine.store.load(ids["a.bin"])
    with pytest.raises(ManifestError):
        FileCipher.open(oldkey, m.file_uid, m.wrapped_key)
    texts = [e["text"] for e in c.get("/api/activity?category=security", headers=H).json()["entries"]]
    assert texts[0] == "Changed your encryption key. The old recovery key no longer works."
    assert lib.activity.sealed_with() == {new["key_id"]}
    assert not (tmp_path / "keys" / "change" / "journal.json").exists()


def test_wrong_confirmation_changes_nothing(tmp_path):
    lib, c = _lib(tmp_path)
    old = lib.engine.keyring.primary.key_id
    assert c.post("/api/security/key/change", headers=H, json={"confirm": "abcd"}).status_code == 400  # no key yet
    new = c.post("/api/security/key/new", headers=H).json()
    wrong = "0000" if not new["recovery_key"].endswith("0000") else "1111"
    r = c.post("/api/security/key/change", headers=H, json={"confirm": wrong})
    assert r.status_code == 400 and "last 4 characters" in r.json()["detail"]
    assert lib.engine.keyring.primary.key_id == old
    assert c.get("/api/security/key", headers=H).json()["state"] == "pending"
    assert c.delete("/api/security/key/new", headers=H).status_code == 204
    assert c.get("/api/security/key", headers=H).json()["state"] == "idle"


def test_full_reencrypt_replaces_every_piece(tmp_path):
    lib, c = _lib(tmp_path)
    data = b"Q" * 3500
    fid = c.post("/api/files?name=q.bin", content=data, headers=H).json()["id"]
    m0 = lib.engine.store.load(fid)
    old_refs = [ch.storage_ref for ch in m0.chunks]
    _change(c, lib, full=True)
    m1 = lib.engine.store.load(fid)
    assert m1.wrapped_key != m0.wrapped_key
    assert not set(old_refs) & {ch.storage_ref for ch in m1.chunks}
    adapter = lib.engine.adapter
    for ref in old_refs:  # old pieces deleted
        with pytest.raises(StorageError):
            adapter.get(ref)
    assert c.get(f"/api/files/{fid}/content", headers=H).content == data
    assert lib.engine.check_file(fid).ok


def test_crash_mid_swap_resumes_and_finishes(tmp_path):
    lib, c = _lib(tmp_path)
    data = [bytes([i]) * 1200 for i in range(4)]
    ids = [c.post(f"/api/files?name={i}.bin", content=d, headers=H).json()["id"] for i, d in enumerate(data)]
    new = c.post("/api/security/key/new", headers=H).json()
    kc = lib.key_change
    calls = {"n": 0}
    real = kc._swap_one

    def crash_after_two(fid, rec, key):
        calls["n"] += 1
        if calls["n"] == 3:
            raise KeyboardInterrupt  # stands in for the process dying
        return real(fid, rec, key)

    kc._swap_one = crash_after_two
    kc._run_real = kc._run

    def run_and_die():
        try:
            kc._run_real()
        except KeyboardInterrupt:
            pass

    kc._run = run_and_die
    c.post("/api/security/key/change", headers=H, json={"confirm": new["recovery_key"][-4:]})
    kc.wait(10)
    j = json.loads((tmp_path / "keys" / "change" / "journal.json").read_text())
    assert j["phase"] == "swap"
    # half the files have the new wrapped key, half the old: all still open
    for fid, d in zip(ids, data):
        assert c.get(f"/api/files/{fid}/content", headers=H).content == d

    # "restart": a new library over the same folders resumes the change
    lib.close()
    lib2, c2 = _lib(tmp_path)
    assert lib2.key_change.resume_if_needed()
    assert lib2.key_change.wait(30)
    assert lib2.engine.keyring.primary.key_id == new["key_id"]
    assert [k.key_id for k in lib2.engine.keyring.all()] == [new["key_id"]]
    for fid, d in zip(ids, data):
        assert lib2.engine.store.load(fid).key_ref == f"master:{new['key_id']}"
        assert c2.get(f"/api/files/{fid}/content", headers=H).content == d


def test_queued_upload_moves_to_new_key(tmp_path):
    lib, c = _lib(tmp_path)
    lib.transfers.close()  # keep the upload queued
    job_id, tmp = lib.transfers.new_upload_path()
    tmp.write_bytes(b"w" * 2200)
    job = lib.transfers.upload(job_id, tmp, "later.bin", 2200)
    old = lib.engine.keyring.primary.key_id
    new = c.post("/api/security/key/new", headers=H).json()
    c.post("/api/security/key/change", headers=H, json={"confirm": new["recovery_key"][-4:]})
    assert lib.key_change.wait(30)
    assert lib.transfers.wait_idle()
    m = lib.engine.store.load(job["file_id"])
    assert m.key_ref == f"master:{new['key_id']}" and old not in {k.key_id for k in lib.engine.keyring.all()}
    assert c.get(f"/api/files/{job['file_id']}/content", headers=H).content == b"w" * 2200


def test_discord_backup_moves_to_new_key_and_old_recovery_key_is_useless(fake, tmp_path):  # noqa: F811
    pc1, lib1 = make_pc(fake, tmp_path / "pc1")
    connect(pc1)
    a = pc1.post("/api/files?name=a.txt", content=b"alpha " * 300, headers=H).json()
    pc1.post("/api/folders", headers=H, json={"name": "Docs"})
    old_recovery = lib1.engine.keyring.primary.recovery_key()
    new = _change(pc1, lib1)
    ch = index_channel(fake)
    # every entry left in #shard-index is sealed with the new key
    for msg in fake.channels[ch]:
        url = msg["attachments"][0]["url"]
        blob = fake.blobs[url.split("cdn.discordapp.com", 1)[1]]
        assert blob[5:21].decode() == new["key_id"]

    pc2, _ = make_pc(fake, tmp_path / "pc2")
    connect(pc2)
    r = pc2.post("/api/settings/restore", headers=H, json={"recovery_key": old_recovery}).json()
    assert r["restored"] == 0
    pc3, _ = make_pc(fake, tmp_path / "pc3")
    connect(pc3)
    r = pc3.post("/api/settings/restore", headers=H, json={"recovery_key": new["recovery_key"]}).json()
    assert r["restored"] == 1 and r["folders"] == 1
    assert pc3.get(f"/api/files/{a['id']}/content", headers=H).content == b"alpha " * 300


def test_failed_backup_upload_keeps_old_key_until_try_again(fake, tmp_path):  # noqa: F811
    pc, lib = make_pc(fake, tmp_path / "pc")
    connect(pc)
    f = pc.post("/api/files?name=a.txt", content=b"x" * 1500, headers=H).json()
    old = lib.engine.keyring.primary.key_id
    real_put = lib.backup.adapter.put

    def offline(data):
        raise StorageError("offline")

    lib.backup.adapter.put = offline
    new = pc.post("/api/security/key/new", headers=H).json()
    pc.post("/api/security/key/change", headers=H, json={"confirm": new["recovery_key"][-4:]})
    assert lib.key_change.wait(30)
    status = pc.get("/api/security/key", headers=H).json()
    assert status["state"] == "failed" and status["phase"] == "backup"
    assert "Try again" in status["error"]
    assert old in {k.key_id for k in lib.engine.keyring.all()}  # still here
    assert pc.get(f"/api/files/{f['id']}/content", headers=H).content == b"x" * 1500
    assert pc.post("/api/security/key/new", headers=H).status_code == 400  # finish this one first

    lib.backup.adapter.put = real_put
    assert pc.post("/api/security/key/resume", headers=H).status_code == 202
    assert lib.key_change.wait(30)
    assert pc.get("/api/security/key", headers=H).json()["state"] == "idle"
    assert {k.key_id for k in lib.engine.keyring.all()} == {new["key_id"]}


def test_key_change_unavailable_without_encryption(tmp_path):
    engine = FileEngine(LocalStorageAdapter(tmp_path / "s", 2000), ManifestStore(tmp_path / "m"), 1000,
                        tmp_path / "staging")
    lib = Library(engine, ThumbnailCache(tmp_path / "t"))
    c = TestClient(create_app(lib, "t" * 32, 100_000))
    assert c.get("/api/security/key", headers=H).json()["available"] is False
    assert c.post("/api/security/key/new", headers=H).status_code == 400
    assert isinstance(lib.key_change, KeyChange)
