"""Byte-for-byte reconstruction across sizes and file types."""

from __future__ import annotations

import io
import random
import zipfile

import pytest

from app.services.chunking import delete_stored_chunks, split_file
from app.services.integrity import sha256_file
from app.services.manifest import expected_chunk_count
from app.services.reconstruction import reconstruct_file
from tests.conftest import CHUNK, stored_files


@pytest.mark.parametrize(
    "size",
    [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 3 * CHUNK, 3 * CHUNK + 7, 25_431],
    ids=lambda s: f"{s}B",
)
def test_roundtrip_is_byte_identical(size, adapter, make_file, tmp_path):
    src = make_file(size)
    manifest = split_file(src, adapter, CHUNK)

    assert manifest.size_bytes == size
    assert len(manifest.chunks) == expected_chunk_count(size, CHUNK)
    assert manifest.sha256 == sha256_file(src)
    if manifest.chunks:
        assert manifest.chunks[-1].length == (size % CHUNK or CHUNK)

    out = reconstruct_file(manifest, adapter, tmp_path / "restored.bin")
    assert out.read_bytes() == src.read_bytes()
    assert sha256_file(out) == manifest.sha256


def test_zero_byte_file_has_valid_empty_manifest(adapter, make_file, tmp_path):
    manifest = split_file(make_file(0), adapter, CHUNK)
    assert manifest.chunks == []
    manifest.validate()
    assert reconstruct_file(manifest, adapter, tmp_path / "empty").read_bytes() == b""


def _zip_bytes() -> bytes:
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w", zipfile.ZIP_DEFLATED) as zf:
        zf.writestr("a.txt", "hello " * 500)
        zf.writestr("b.bin", random.Random(1).randbytes(3000))
    return buf.getvalue()


SYNTHETIC_FORMATS = {
    "doc.pdf": b"%PDF-1.7\n" + random.Random(2).randbytes(4321) + b"\n%%EOF\n",
    "archive.zip": _zip_bytes(),
    "image.png": b"\x89PNG\r\n\x1a\n" + random.Random(3).randbytes(5000),
    "video.mp4": b"\x00\x00\x00\x18ftypmp42" + random.Random(4).randbytes(7777),
    "all_bytes.bin": bytes(range(256)) * 20,
}


@pytest.mark.parametrize("name", SYNTHETIC_FORMATS)
def test_format_agnostic_roundtrip(name, adapter, make_file, tmp_path):
    data = SYNTHETIC_FORMATS[name]
    src = make_file(data=data, name=name)
    manifest = split_file(src, adapter, CHUNK)
    assert manifest.original_filename == name
    out = reconstruct_file(manifest, adapter, tmp_path / f"restored_{name}")
    assert out.read_bytes() == data
    if name.endswith(".zip"):
        with zipfile.ZipFile(out) as zf:
            assert zf.testzip() is None


def test_chunks_are_stored_as_separate_objects(adapter, make_file, storage_root):
    manifest = split_file(make_file(3 * CHUNK + 1), adapter, CHUNK)
    assert len(stored_files(storage_root)) == 4
    assert len({c.storage_ref for c in manifest.chunks}) == 4


def test_delete_stored_chunks_removes_all_objects(adapter, make_file, storage_root):
    manifest = split_file(make_file(5 * CHUNK), adapter, CHUNK)
    delete_stored_chunks(manifest, adapter)
    assert stored_files(storage_root) == []


def test_reconstruct_refuses_to_overwrite(adapter, make_file, tmp_path):
    manifest = split_file(make_file(10), adapter, CHUNK)
    dest = tmp_path / "exists.bin"
    dest.write_bytes(b"keep me")
    with pytest.raises(FileExistsError):
        reconstruct_file(manifest, adapter, dest)
    assert dest.read_bytes() == b"keep me"
    reconstruct_file(manifest, adapter, dest, overwrite=True)
    assert dest.stat().st_size == 10


def test_separate_staging_dir_is_cleaned(adapter, make_file, tmp_path):
    staging = tmp_path / "staging"
    manifest = split_file(make_file(2500), adapter, CHUNK)
    reconstruct_file(manifest, adapter, tmp_path / "out.bin", staging_dir=staging)
    assert list(staging.iterdir()) == []
