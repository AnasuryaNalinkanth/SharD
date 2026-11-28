"""Low CPU/RAM footprint: the window process's server routes and signals,
the power module, and transfer memory (window follows the adaptive limit,
read-back hashed as it streams)."""

from __future__ import annotations

import hashlib
import sys
import threading

import pytest
from fastapi.testclient import TestClient

from app.core import power
from app.main import create_app
from app.services.chunking import split_file
from app.storage import LocalStorageAdapter
from app.storage.ratelimit import AdaptiveConcurrency, limit_of
from tests.test_transfers import DATA, H, TOKEN, open_library, queue_upload


@pytest.fixture
def desktop(tmp_path):
    lib = open_library(tmp_path)
    queue_upload(lib)
    assert lib.transfers.wait_idle()
    client = TestClient(create_app(lib, TOKEN, max_upload_bytes=100_000, desktop_open_dir=tmp_path / "open"))
    [f] = client.get("/api/files", headers=H).json()
    return lib, client, f


def test_desktop_routes_need_the_token(desktop):
    _lib, client, f = desktop
    assert client.get(f"/api/desktop/files/{f['id']}/name").status_code == 401


def test_desktop_download_and_zip_jobs(desktop, tmp_path):
    lib, client, f = desktop
    assert client.get(f"/api/desktop/files/{f['id']}/name", headers=H).json() == {"ok": True, "name": "big.bin"}
    dest = tmp_path / "saved" / "big.bin"
    r = client.post("/api/desktop/download", json={"file_id": f["id"], "dest": str(dest)}, headers=H).json()
    assert r["ok"] and r["job"]["kind"] == "download"
    assert lib.transfers.wait_idle() and dest.read_bytes() == DATA

    body = {"file_ids": [f["id"]], "folder_ids": [], "name": "My files"}
    assert client.post("/api/desktop/zip", json=body, headers=H).json() == {"ok": True, "filename": "My files.zip"}
    out = tmp_path / "saved" / "My files.zip"
    r = client.post("/api/desktop/zip", json={**body, "dest": str(out)}, headers=H).json()
    assert r["ok"] and r["job"]["kind"] == "zip"
    assert lib.transfers.wait_idle() and out.stat().st_size > 0


def test_desktop_errors_come_back_as_ok_false(desktop):
    _lib, client, _f = desktop
    r = client.post("/api/desktop/zip", json={"file_ids": [], "folder_ids": []}, headers=H).json()
    assert r == {"ok": False, "error": "There is nothing to download in that selection"}
    r = client.get("/api/desktop/files/nope/name", headers=H).json()
    assert r["ok"] is False and r["error"]


def test_desktop_routes_only_in_the_desktop_app(tmp_path):
    lib = open_library(tmp_path)
    client = TestClient(create_app(lib, TOKEN, max_upload_bytes=100_000))
    assert client.post("/api/desktop/open", json={"file_id": "x"}, headers=H).status_code in (404, 405)


@pytest.mark.skipif(sys.platform != "win32", reason="named events are Windows-only")
def test_window_signals_front_then_close():
    import os

    import desktop_tray as t

    sig = t.WindowSignals()
    fronted, gone = threading.Event(), threading.Event()
    t.watch_window_signals(sig.front_name, sig.close_name, os.getpid(), fronted.set, gone.set)
    sig.front(os.getpid())
    assert fronted.wait(5) and not gone.is_set()
    sig.close()
    assert gone.wait(5)


def test_power_does_nothing_unless_enabled(monkeypatch):
    calls = []
    monkeypatch.setattr(power, "_k32", lambda: calls.append(1))
    power.set_background(True)
    power.busy(True)
    power.busy(False)
    power.set_background(False)
    assert calls == [] and power._busy == 0


def test_transfers_tell_power_when_they_run(tmp_path, monkeypatch):
    seen = []
    monkeypatch.setattr(power, "busy", seen.append)
    lib = open_library(tmp_path)
    queue_upload(lib)
    assert lib.transfers.wait_idle()
    for _ in range(100):  # the worker reports idle just after the last job
        if seen[-1:] == [False]:
            break
        threading.Event().wait(0.01)
    assert seen[0] is True and seen[-1] is False


class Streaming(LocalStorageAdapter):
    """Local storage with Discord's parallel limit and a streamed read-back."""

    def __init__(self, *a, **kw):
        super().__init__(*a, **kw)
        self.parallel = AdaptiveConcurrency(start=2, low=1, high=8)
        self.hashed = 0
        self.in_flight = self.most_in_flight = 0
        self._lock = threading.Lock()

    def put(self, data: bytes) -> str:
        with self._lock:
            self.in_flight += 1
            self.most_in_flight = max(self.most_in_flight, self.in_flight)
        try:
            return super().put(data)
        finally:
            with self._lock:
                self.in_flight -= 1

    def get(self, ref: str) -> bytes:  # the upload must not read pieces back whole
        raise AssertionError("read-back should stream")

    def sha256_of(self, ref: str) -> str:
        self.hashed += 1
        return hashlib.sha256(super().get(ref)).hexdigest()


def test_upload_read_back_streams_and_window_follows_limit(tmp_path, make_file):
    adapter = Streaming(tmp_path / "s", 2000)
    adapter.parallel.grow_after = 10_000  # stay at 2
    assert limit_of(adapter) == 2
    src = make_file(20_500)
    m = split_file(src, adapter, 1000)
    assert len(m.chunks) == 21 and adapter.hashed == 21
    assert adapter.most_in_flight <= 2


def test_fallback_scan_is_rare_while_every_folder_is_watched(tmp_path):
    lib = open_library(tmp_path / "lib")
    sync = lib.sync
    folder = tmp_path / "pc"
    folder.mkdir()
    sid = sync.add(str(folder))["id"]
    assert sync._full_scan_every() == sync.interval  # no watcher running yet
    sync._start_watcher()
    try:
        if sync._observer is None:
            pytest.skip("watchdog is not installed")
        sync._refresh_watches()
        assert sid in sync._watches
        assert sync._full_scan_every() == sync.watched_interval == 900
        sync._watches.pop(sid)  # e.g. a network drive the watcher can't follow
        assert sync._full_scan_every() == sync.interval == 60
    finally:
        sync.stop()
