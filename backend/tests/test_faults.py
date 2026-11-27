"""Missing, corrupt, reordered chunks; injected failures; cleanup."""

from __future__ import annotations

import dataclasses

import pytest

from app.services.chunking import split_file
from app.services.integrity import (
    ChunkCorruptError,
    ChunkMissingError,
    IntegrityError,
    ManifestError,
)
from app.services.reconstruction import reconstruct_file
from app.storage import FaultPlan, InjectedFaultError
from tests.conftest import CHUNK, stored_files


@pytest.fixture
def stored(adapter, make_file):
    src = make_file(4 * CHUNK + 123)
    return src, split_file(src, adapter, CHUNK)


def _assert_no_output(tmp_path, dest):
    assert not dest.exists()
    assert not list(tmp_path.glob(".shard-*.part"))


def test_missing_chunk_detected(stored, adapter, tmp_path):
    _, manifest = stored
    adapter.delete(manifest.chunks[2].storage_ref)
    dest = tmp_path / "out.bin"
    with pytest.raises(ChunkMissingError):
        reconstruct_file(manifest, adapter, dest)
    _assert_no_output(tmp_path, dest)


def test_corrupt_chunk_on_disk_detected(stored, adapter, tmp_path):
    _, manifest = stored
    path = adapter._path(manifest.chunks[1].storage_ref)
    raw = bytearray(path.read_bytes())
    raw[500] ^= 0x01  # single bit flip
    path.write_bytes(bytes(raw))
    dest = tmp_path / "out.bin"
    with pytest.raises(ChunkCorruptError, match="SHA-256"):
        reconstruct_file(manifest, adapter, dest)
    _assert_no_output(tmp_path, dest)


def test_truncated_chunk_detected(stored, adapter, tmp_path):
    _, manifest = stored
    path = adapter._path(manifest.chunks[0].storage_ref)
    path.write_bytes(path.read_bytes()[:-1])
    with pytest.raises(ChunkCorruptError, match="bytes"):
        reconstruct_file(manifest, adapter, tmp_path / "out.bin")


def test_swapped_storage_refs_detected(stored, adapter, tmp_path):
    _, manifest = stored
    c = manifest.chunks
    c[0], c[1] = (
        dataclasses.replace(c[0], storage_ref=c[1].storage_ref),
        dataclasses.replace(c[1], storage_ref=c[0].storage_ref),
    )
    with pytest.raises(ChunkCorruptError):
        reconstruct_file(manifest, adapter, tmp_path / "out.bin")


def test_reordered_manifest_entries_rejected(stored, adapter, tmp_path):
    _, manifest = stored
    manifest.chunks[0], manifest.chunks[1] = manifest.chunks[1], manifest.chunks[0]
    with pytest.raises(ManifestError):
        reconstruct_file(manifest, adapter, tmp_path / "out.bin")


def test_whole_file_hash_mismatch_detected(stored, adapter, tmp_path):
    _, manifest = stored
    manifest.sha256 = "0" * 64
    dest = tmp_path / "out.bin"
    with pytest.raises(IntegrityError, match="SHA-256"):
        reconstruct_file(manifest, adapter, dest)
    _assert_no_output(tmp_path, dest)


def test_injected_get_corruption_detected(make_adapter, make_file, tmp_path):
    adapter = make_adapter()
    manifest = split_file(make_file(3 * CHUNK), adapter, CHUNK, verify_after_store=False)
    adapter.fault_plan.corrupt_get_calls = {2}
    with pytest.raises(ChunkCorruptError):
        reconstruct_file(manifest, adapter, tmp_path / "out.bin")


def test_injected_get_failure_cleans_staging(make_adapter, make_file, tmp_path):
    adapter = make_adapter()
    manifest = split_file(make_file(3 * CHUNK), adapter, CHUNK, verify_after_store=False)
    adapter.fault_plan.fail_get_calls = {3}
    dest = tmp_path / "out.bin"
    with pytest.raises(InjectedFaultError):
        reconstruct_file(manifest, adapter, dest)
    _assert_no_output(tmp_path, dest)


def test_put_failure_mid_split_leaves_no_orphans(make_adapter, make_file, storage_root):
    adapter = make_adapter(plan=FaultPlan(fail_put_calls={3}))
    with pytest.raises(InjectedFaultError):
        split_file(make_file(5 * CHUNK), adapter, CHUNK)
    assert stored_files(storage_root) == []


def test_readback_corruption_during_split_detected_and_cleaned(
    make_adapter, make_file, storage_root
):
    adapter = make_adapter(plan=FaultPlan(corrupt_get_calls={2}))
    with pytest.raises(ChunkCorruptError, match="read-back"):
        split_file(make_file(4 * CHUNK), adapter, CHUNK)
    assert stored_files(storage_root) == []


def test_fault_plan_is_deterministic(make_adapter, make_file):
    for _ in range(3):
        adapter = make_adapter(plan=FaultPlan(fail_put_calls={2}))
        with pytest.raises(InjectedFaultError, match="call 2"):
            split_file(make_file(3 * CHUNK), adapter, CHUNK)
