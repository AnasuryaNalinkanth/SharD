"""Durable transfers: resume after a closed app, whole-transfer retries, cancel."""

from __future__ import annotations

import random
import threading
from pathlib import Path

import pytest
from fastapi.testclient import TestClient

from app.main import create_app
from app.services.encryption import Keyring
from app.services.engine import FileEngine
from app.services.library import Library
from app.services.manifest_store import ManifestStore
from app.services.reconstruction import restore_resumable
from app.services.retry import NO_RETRY
from app.services.thumbnails import ThumbnailCache
from app.services.transfers import TransferRetry
from app.storage import FaultPlan, LocalStorageAdapter, StorageError
from tests.conftest import stored_files

TOKEN = "t" * 32
H = {"X-SharD-Token": TOKEN}
FAST = TransferRetry(attempts=4, base_delay=0.01, max_delay=0.02)
DATA = random.Random(3).randbytes(5500)  # 6 pieces of 1000 bytes


class Hooked(LocalStorageAdapter):
    """Local storage that can run a hook before each put (pause, stop, fail)."""

    hook = None

    def put(self, data: bytes) -> str:
        if self.hook:
            self.hook(self.put_calls + 1)
        return super().put(data)


def open_library(root: Path, plan: FaultPlan | None = None, retry: TransferRetry = FAST) -> Library:
    adapter = Hooked(root / "storage", 2000, fault_plan=plan)
    engine = FileEngine(adapter, ManifestStore(root / "manifests"), 1000, root / "staging",
                        retry=NO_RETRY, keyring=Keyring(root / "keys"), encrypt=True)
    lib = Library(engine, ThumbnailCache(root / "thumbs"))
    lib.transfers.retry = retry
    return lib


def queue_upload(lib: Library, data: bytes = DATA, name: str = "big.bin") -> dict:
    job_id, recv = lib.transfers.new_upload_path()
    recv.write_bytes(data)
    return lib.transfers.upload(job_id, recv, name, len(data))


def restored(lib: Library, file_id: str, tmp: Path) -> bytes:
    return lib.restore_to(file_id, tmp / "out.bin", overwrite=True).read_bytes()


def test_background_upload_api(tmp_path):
    lib = open_library(tmp_path)
    client = TestClient(create_app(lib, TOKEN, max_upload_bytes=100_000))
    r = client.post("/api/files?name=a/b:report.bin&background=1", content=DATA, headers=H)
    assert r.status_code == 202, r.text
    job = r.json()
    assert job["kind"] == "upload" and job["total_chunks"] == 6 and job["name"] == "b_report.bin"
    assert lib.transfers.wait_idle()
    [done] = client.get("/api/transfers", headers=H).json()
    assert done["state"] == "done" and done["done_bytes"] == len(DATA)
    [f] = client.get("/api/files", headers=H).json()
    assert f["id"] == job["file_id"] and f["name"] == "b_report.bin"
    assert restored(lib, f["id"], tmp_path) == DATA
    assert list(lib.transfers.root.iterdir()) == []  # job files and source copy removed
    assert client.post("/api/transfers/clear", headers=H).status_code == 204
    assert client.get("/api/transfers", headers=H).json() == []
    assert client.post("/api/transfers/nope/cancel", headers=H).status_code == 404


def test_upload_resumes_after_app_closes(tmp_path):
    lib = open_library(tmp_path)
    lib.engine.adapter.hook = lambda n: lib.transfers.close() if n == 3 else None
    job = queue_upload(lib)
    assert lib.transfers.wait_idle()
    assert lib.engine.adapter.put_calls == 3  # stopped after the third piece
    assert lib.list() == []  # not visible until complete

    lib2 = open_library(tmp_path)  # next launch
    assert lib2.startup_cleanup()["orphans_removed"] == 0  # unfinished pieces kept
    [again] = lib2.transfers.list()
    assert (again["state"], again["done_chunks"]) == ("queued", 3)
    lib2.transfers.start()
    assert lib2.transfers.wait_idle()
    assert lib2.transfers.get(job["id"])["state"] == "done"
    assert lib2.engine.adapter.put_calls == 3  # only the missing pieces were sent
    assert restored(lib2, job["file_id"], tmp_path) == DATA
    assert len(stored_files(tmp_path / "storage")) == 6


def test_transient_errors_retried_for_whole_transfer(tmp_path):
    lib = open_library(tmp_path, FaultPlan(fail_put_calls={2, 3, 5}))
    job = queue_upload(lib)
    assert lib.transfers.wait_idle()
    final = lib.transfers.get(job["id"])
    assert final["state"] == "done" and final["attempt"] == 3
    assert restored(lib, job["file_id"], tmp_path) == DATA
    assert len(stored_files(tmp_path / "storage")) == 6  # no duplicates left behind


def test_gives_up_then_retry_button_continues(tmp_path):
    lib = open_library(tmp_path, FaultPlan(fail_put_calls={3, 4, 5, 6}))
    job = queue_upload(lib)
    assert lib.transfers.wait_idle()
    failed = lib.transfers.get(job["id"])
    assert failed["state"] == "failed" and "Retry" in failed["error"] and failed["done_chunks"] == 2
    lib.transfers.retry_job(job["id"])
    assert lib.transfers.wait_idle()
    assert lib.transfers.get(job["id"])["state"] == "done"
    assert restored(lib, job["file_id"], tmp_path) == DATA


def test_cancel_running_upload_deletes_stored_pieces(tmp_path):
    lib = open_library(tmp_path)
    reached, release = threading.Event(), threading.Event()

    def pause(n):
        if n == 3:
            reached.set()
            release.wait(5)

    lib.engine.adapter.hook = pause
    job = queue_upload(lib)
    assert reached.wait(5)
    assert lib.transfers.cancel(job["id"])["cancelling"] is True
    release.set()
    assert lib.transfers.wait_idle()
    assert lib.transfers.get(job["id"])["state"] == "cancelled"
    assert stored_files(tmp_path / "storage") == []
    assert lib.list() == [] and list(lib.transfers.root.iterdir()) == []


def test_cancel_failed_upload_cleans_up(tmp_path):
    lib = open_library(tmp_path, FaultPlan(fail_put_calls={4}), TransferRetry(attempts=1))
    job = queue_upload(lib)
    assert lib.transfers.wait_idle()
    assert lib.transfers.get(job["id"])["state"] == "failed"
    assert len(stored_files(tmp_path / "storage")) == 3
    lib.transfers.cancel(job["id"])
    assert stored_files(tmp_path / "storage") == []
    assert list(lib.transfers.root.iterdir()) == []


def test_download_job_and_cancel(tmp_path):
    lib = open_library(tmp_path)
    job = queue_upload(lib)
    assert lib.transfers.wait_idle()
    dest = tmp_path / "saved" / "copy.bin"
    d = lib.transfers.download(job["file_id"], dest)
    assert lib.transfers.wait_idle()
    assert lib.transfers.get(d["id"])["state"] == "done" and dest.read_bytes() == DATA

    lib.transfers.close(timeout=5)  # queue without running, then cancel
    d2 = lib.transfers.download(job["file_id"], tmp_path / "never.bin")
    lib.transfers.close(timeout=5)
    assert lib.transfers.cancel(d2["id"])["state"] == "cancelled"
    assert not (tmp_path / "never.bin").exists()


def test_download_of_deleted_file_fails_cleanly(tmp_path):
    lib = open_library(tmp_path)
    job = queue_upload(lib)
    assert lib.transfers.wait_idle()
    lib.transfers.close(timeout=5)
    d = lib.transfers.download(job["file_id"], tmp_path / "x.bin")
    lib.transfers.close(timeout=5)
    lib.delete(job["file_id"])
    lib.transfers.start()
    assert lib.transfers.wait_idle()
    assert lib.transfers.get(d["id"])["error"] == "This file was deleted from SharD."


def test_restore_resumes_from_partial_file(tmp_path):
    lib = open_library(tmp_path)
    job = queue_upload(lib)
    assert lib.transfers.wait_idle()
    manifest = lib.engine.store.load(job["file_id"])
    adapter, part = lib.engine.adapter, tmp_path / "x.part"

    def stop_after_two(done, _bytes):
        if done == 2:
            raise KeyboardInterrupt

    with pytest.raises(KeyboardInterrupt):
        restore_resumable(manifest, adapter, part, keyring=lib.engine.keyring, on_chunk=stop_after_two)
    # pieces are written at their offsets in a file of the full size
    assert part.stat().st_size == len(DATA) and part.read_bytes()[:2000] == DATA[:2000]
    with open(part, "r+b") as f:  # damage piece 2 and add junk past the end
        f.seek(1500)
        f.write(b"\x00")
        f.seek(0, 2)
        f.write(b"junk")
    before = adapter.get_calls
    restore_resumable(manifest, adapter, part, keyring=lib.engine.keyring)
    assert adapter.get_calls - before == 5  # piece 1 kept, pieces 2-6 fetched
    assert part.read_bytes() == DATA


def test_job_survives_provider_removed(tmp_path):
    lib = open_library(tmp_path)
    lib.transfers.close(timeout=5)
    job = queue_upload(lib)
    lib.transfers.close(timeout=5)
    lib.engine.adapters.pop("local")
    lib.transfers.start()
    assert lib.transfers.wait_idle()
    assert "no longer set up" in lib.transfers.get(job["id"])["error"]


def test_lost_source_copy_marked_failed(tmp_path):
    lib = open_library(tmp_path)
    lib.transfers.close(timeout=5)
    job = queue_upload(lib)
    lib.transfers.close(timeout=5)
    lib.transfers.src_path(job["id"]).unlink()
    lib2 = open_library(tmp_path)
    assert lib2.transfers.get(job["id"])["state"] == "failed"
    with pytest.raises(StorageError):
        lib2.transfers.retry_job(job["id"])
