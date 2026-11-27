"""AES-GCM encryption of stored pieces: confidentiality, tamper detection, keys."""

from __future__ import annotations

import dataclasses

import pytest

from app.services.encryption import OVERHEAD, FileCipher, Keyring, MasterKey, MissingKeyError
from app.services.engine import FileEngine
from app.services.integrity import ChunkCorruptError, ManifestError
from app.services.manifest import Manifest
from app.services.manifest_store import ManifestStore
from app.services.retry import RetryPolicy
from app.storage import LocalStorageAdapter, ObjectTooLargeError
from tests.conftest import stored_files

FAST = RetryPolicy(attempts=2, base_delay=0)


@pytest.fixture
def keyring(tmp_path) -> Keyring:
    return Keyring(tmp_path / "keys")


@pytest.fixture
def engine(tmp_path, keyring) -> FileEngine:
    return FileEngine(LocalStorageAdapter(tmp_path / "s", 2000), ManifestStore(tmp_path / "m"),
                      1000, tmp_path / "st", retry=FAST, keyring=keyring)


def test_roundtrip_and_pieces_are_not_plaintext(engine, make_file, tmp_path):
    marker = b"SECRET-MARKER-" * 100  # 1400 bytes, spans two pieces
    src = make_file(data=marker + b"tail")
    fid, m = engine.store_file(src)
    assert m.encrypted and m.key_ref == engine.keyring.primary.key_ref and m.file_uid == fid
    for p in stored_files(tmp_path / "s"):
        raw = p.read_bytes()
        assert b"SECRET" not in raw
    assert sorted(p.stat().st_size for p in stored_files(tmp_path / "s")) == sorted(
        c.length + OVERHEAD for c in m.chunks
    )
    out = engine.restore_file(fid, tmp_path / "out.bin")
    assert out.read_bytes() == src.read_bytes()


@pytest.mark.parametrize("size", [0, 1, 999, 1000, 1001, 3000])
def test_boundaries_encrypted(engine, make_file, tmp_path, size):
    src = make_file(size)
    fid, _ = engine.store_file(src)
    assert engine.restore_file(fid, tmp_path / f"o{size}").read_bytes() == src.read_bytes()


def test_tampered_ciphertext_detected(engine, make_file, tmp_path):
    fid, m = engine.store_file(make_file(2500))
    p = engine.adapter._path(m.chunks[1].storage_ref)
    raw = bytearray(p.read_bytes())
    raw[40] ^= 1
    p.write_bytes(bytes(raw))
    with pytest.raises(ChunkCorruptError, match="authentication"):
        engine.restore_file(fid, tmp_path / "o")
    assert engine.check_file(fid).corrupt == [1]


def test_swapped_pieces_fail_authentication(engine, make_file, tmp_path):
    fid, m = engine.store_file(make_file(2000))
    c = m.chunks
    m.chunks = [dataclasses.replace(c[0], storage_ref=c[1].storage_ref),
                dataclasses.replace(c[1], storage_ref=c[0].storage_ref)]
    engine.store.save(fid, m)
    assert engine.check_file(fid).corrupt == [0, 1]


def test_piece_moved_between_files_fails(engine, make_file):
    a, ma = engine.store_file(make_file(1000))
    b, mb = engine.store_file(make_file(1000, name="other.bin"))
    mb.chunks = [dataclasses.replace(mb.chunks[0], storage_ref=ma.chunks[0].storage_ref,
                                     sha256=ma.chunks[0].sha256)]
    engine.store.save(b, mb)
    assert engine.check_file(b).corrupt == [0]


def test_tampered_wrapped_key_rejected(engine, make_file, tmp_path):
    fid, m = engine.store_file(make_file(500))
    m.wrapped_key = FileCipher.create(MasterKey.generate(), fid)[1]
    engine.store.save(fid, m)
    with pytest.raises(ManifestError, match="unwrapped"):
        engine.restore_file(fid, tmp_path / "o")


def test_missing_key_explains_recovery(engine, make_file, tmp_path):
    fid, m = engine.store_file(make_file(500))
    other = FileEngine(engine.adapter, engine.store, 1000, tmp_path / "st2",
                       keyring=Keyring(tmp_path / "other-keys"))
    with pytest.raises(MissingKeyError, match="recovery key"):
        other.restore_file(fid, tmp_path / "o")


def test_recovery_key_restores_access(engine, make_file, tmp_path):
    src = make_file(1500)
    fid, _ = engine.store_file(src)
    recovery = engine.keyring.primary.recovery_key()
    new_pc = Keyring(tmp_path / "new-pc-keys")
    new_pc.add(MasterKey.from_recovery_key(recovery.upper().replace("-", " ")))
    other = FileEngine(engine.adapter, engine.store, 1000, tmp_path / "st2", keyring=new_pc)
    assert other.restore_file(fid, tmp_path / "o").read_bytes() == src.read_bytes()


def test_keyring_persists_primary(tmp_path):
    k1 = Keyring(tmp_path / "k").primary
    assert Keyring(tmp_path / "k").primary.key_id == k1.key_id
    assert "key" not in repr(k1).replace("key_id", "")


@pytest.mark.parametrize("bad", ["", "abc", "g" * 64, "0" * 63])
def test_bad_recovery_keys(bad):
    with pytest.raises(ValueError):
        MasterKey.from_recovery_key(bad)


def test_unencrypted_files_still_readable(tmp_path, keyring, make_file):
    store = ManifestStore(tmp_path / "m")
    adapter = LocalStorageAdapter(tmp_path / "s", 2000)
    plain = FileEngine(adapter, store, 1000, tmp_path / "st")
    src = make_file(1234)
    fid, m = plain.store_file(src)
    assert not m.encrypted
    enc = FileEngine(adapter, store, 1000, tmp_path / "st", keyring=keyring)
    assert enc.restore_file(fid, tmp_path / "o").read_bytes() == src.read_bytes()


def test_overhead_counted_against_cap(tmp_path, keyring, make_file):
    e = FileEngine(LocalStorageAdapter(tmp_path / "s", 1010), ManifestStore(tmp_path / "m"),
                   1000, tmp_path / "st", keyring=keyring)
    with pytest.raises(ObjectTooLargeError, match="encryption"):
        e.store_file(make_file(10))


def test_encrypted_manifest_requires_key_fields(engine, make_file):
    _, m = engine.store_file(make_file(10))
    m.wrapped_key = None
    with pytest.raises(ManifestError):
        m.validate()
    assert Manifest.from_json(dataclasses.replace(m, wrapped_key="x").to_json()).wrapped_key == "x"
