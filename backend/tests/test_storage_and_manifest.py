"""Adapter contract, object cap, manifest validation and settings."""

from __future__ import annotations

import dataclasses

import pytest

from app.core.config import ConfigError, Settings
from app.services.chunking import split_file
from app.services.integrity import ManifestError
from app.services.manifest import Manifest, expected_chunk_count
from app.storage import (
    LocalStorageAdapter,
    ObjectNotFoundError,
    ObjectTooLargeError,
    StorageError,
)
from tests.conftest import CAP, CHUNK, stored_files

# --- adapter ---------------------------------------------------------------


def test_put_get_delete(adapter):
    ref = adapter.put(b"hello")
    assert adapter.get(ref) == b"hello"
    assert adapter.capabilities.name == "local"
    assert adapter.health_check()
    adapter.delete(ref)
    with pytest.raises(ObjectNotFoundError):
        adapter.get(ref)
    adapter.delete(ref)  # idempotent


def test_object_cap_enforced_at_exact_boundary(adapter, storage_root):
    adapter.put(b"x" * CAP)
    with pytest.raises(ObjectTooLargeError):
        adapter.put(b"x" * (CAP + 1))
    assert len(stored_files(storage_root)) == 1


def test_chunk_size_above_cap_rejected_before_storing(adapter, make_file, storage_root):
    with pytest.raises(ObjectTooLargeError):
        split_file(make_file(10 * CHUNK), adapter, CAP + 1)
    assert stored_files(storage_root) == []


def test_duplicate_writes_get_distinct_refs(adapter):
    a, b = adapter.put(b"same"), adapter.put(b"same")
    assert a != b
    assert adapter.get(a) == adapter.get(b) == b"same"


@pytest.mark.parametrize(
    "ref", ["../../etc/passwd", "..\\..\\x", "ab/../cd", "", "A" * 32, "0" * 31, None]
)
def test_traversal_and_malformed_refs_rejected(adapter, ref):
    for op in (adapter.get, adapter.delete):
        with pytest.raises(StorageError):
            op(ref)


def test_no_tmp_files_left_after_put(adapter, storage_root):
    adapter.put(b"abc")
    assert not [p for p in stored_files(storage_root) if p.suffix == ".tmp"]


# --- manifest --------------------------------------------------------------


def test_chunk_count_math_from_spec():
    assert expected_chunk_count(10**9, 10_000_000) == 100  # 1 GB
    assert expected_chunk_count(2**30, 10_000_000) == 108  # 1 GiB
    assert expected_chunk_count(0, 10) == 0
    assert expected_chunk_count(1, 10) == 1
    assert expected_chunk_count(10, 10) == 1
    assert expected_chunk_count(11, 10) == 2


@pytest.fixture
def manifest(adapter, make_file) -> Manifest:
    return split_file(make_file(3 * CHUNK + 5), adapter, CHUNK)


def test_manifest_json_roundtrip(manifest):
    assert Manifest.from_json(manifest.to_json()) == manifest


@pytest.mark.parametrize(
    "mutate",
    [
        pytest.param(lambda m: m.chunks.pop(1), id="missing-chunk"),
        pytest.param(lambda m: m.chunks.insert(1, m.chunks[1]), id="duplicate-chunk"),
        pytest.param(
            lambda m: m.chunks.__setitem__(2, dataclasses.replace(m.chunks[2], sequence=7)),
            id="bad-sequence",
        ),
        pytest.param(
            lambda m: m.chunks.__setitem__(1, dataclasses.replace(m.chunks[1], offset=0)),
            id="bad-offset",
        ),
        pytest.param(
            lambda m: m.chunks.__setitem__(0, dataclasses.replace(m.chunks[0], length=999)),
            id="short-nonfinal",
        ),
        pytest.param(
            lambda m: m.chunks.__setitem__(0, dataclasses.replace(m.chunks[0], sha256="zz")),
            id="bad-chunk-hash",
        ),
        pytest.param(
            lambda m: m.chunks.__setitem__(0, dataclasses.replace(m.chunks[0], storage_ref="")),
            id="empty-ref",
        ),
        pytest.param(lambda m: setattr(m, "size_bytes", m.size_bytes + 1), id="size-mismatch"),
        pytest.param(lambda m: setattr(m, "sha256", "abc"), id="bad-file-hash"),
        pytest.param(lambda m: setattr(m, "version", 99), id="bad-version"),
        pytest.param(lambda m: setattr(m, "encryption_scheme", "rot13"), id="bad-scheme"),
        pytest.param(lambda m: setattr(m, "chunk_size", 0), id="zero-chunk-size"),
    ],
)
def test_invalid_manifest_rejected(manifest, mutate):
    mutate(manifest)
    with pytest.raises(ManifestError):
        manifest.validate()


@pytest.mark.parametrize(
    "text", ["", "not json", "[]", '{"chunks": []}', '{"chunks": [{"x": 1}]}']
)
def test_malformed_manifest_json_rejected(text):
    with pytest.raises(ManifestError):
        Manifest.from_json(text)


# --- settings and real default sizes ---------------------------------------


def test_settings_defaults(monkeypatch):
    for name in ("STORAGE_PROVIDER", "LOCAL_OBJECT_LIMIT_BYTES", "CHUNK_SIZE_BYTES"):
        monkeypatch.delenv(name, raising=False)
    s = Settings.from_env()
    assert (s.local_object_limit_bytes, s.chunk_size_bytes) == (32 * 1024 * 1024, 20 * 1024 * 1024 - 28)
    assert s.chunk_size_bytes + 28 == s.discord_max_upload_bytes  # one piece = one full attachment


@pytest.mark.parametrize(
    "env",
    [
        {"CHUNK_SIZE_BYTES": "40000000"},  # above the 32 MiB local piece limit
        {"CHUNK_SIZE_BYTES": "0"},
        {"CHUNK_SIZE_BYTES": "ten"},
        {"STORAGE_PROVIDER": "discord"},
    ],
)
def test_settings_rejects_bad_values(monkeypatch, env):
    for k, v in env.items():
        monkeypatch.setenv(k, v)
    with pytest.raises(ConfigError):
        Settings.from_env()


def test_default_sizes_roundtrip(tmp_path, make_file):
    """25 MB file at the real 10 MB chunk / 20 MB cap: 3 chunks, last one short."""
    adapter = LocalStorageAdapter(tmp_path / "s", max_object_bytes=20_000_000)
    src = make_file(25_000_000)
    from app.services.reconstruction import reconstruct_file

    manifest = split_file(src, adapter, 10_000_000)
    assert [c.length for c in manifest.chunks] == [10_000_000, 10_000_000, 5_000_000]
    out = reconstruct_file(manifest, adapter, tmp_path / "out.bin")
    assert out.read_bytes() == src.read_bytes()
