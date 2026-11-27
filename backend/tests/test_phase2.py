"""Phase 2: manifest store, health scan, retries, duplicates, reconciliation."""

from __future__ import annotations

import time

import pytest

from app.core.config import Settings
from app.services.chunking import split_file
from app.services.engine import FileEngine
from app.services.health import scan_file
from app.services.integrity import ManifestError
from app.services.manifest_store import ManifestStore, UnknownFileError, new_file_id
from app.services.reconcile import find_orphans
from app.services.retry import RetryPolicy, call_with_retries
from app.storage import (
    FaultPlan,
    InjectedFaultError,
    LocalStorageAdapter,
    ObjectTooLargeError,
    StorageError,
)
from tests.conftest import CAP, CHUNK, stored_files

FAST = RetryPolicy(attempts=3, base_delay=0.0)


@pytest.fixture
def store(tmp_path) -> ManifestStore:
    return ManifestStore(tmp_path / "manifests")


@pytest.fixture
def engine(tmp_path, make_adapter, store) -> FileEngine:
    return FileEngine(make_adapter(), store, CHUNK, tmp_path / "staging", retry=FAST)


# --- manifest store --------------------------------------------------------


def test_manifest_survives_new_store_instance(adapter, make_file, store, tmp_path):
    m = split_file(make_file(2500), adapter, CHUNK)
    fid = new_file_id()
    store.save(fid, m)
    assert ManifestStore(tmp_path / "manifests").load(fid) == m
    assert store.ids() == [fid]


@pytest.mark.parametrize("bad", ["../x", "a" * 31, "A" * 32, "", None])
def test_store_rejects_bad_ids(store, bad):
    with pytest.raises(ValueError):
        store.load(bad)


def test_store_unknown_and_tampered(store):
    fid = new_file_id()
    with pytest.raises(UnknownFileError):
        store.load(fid)
    (store.root / f"{fid}.json").write_text('{"version": 1}')
    with pytest.raises(ManifestError):
        store.load(fid)


# --- health scan -----------------------------------------------------------


def test_scan_reports_missing_and_corrupt_chunks(adapter, make_file):
    m = split_file(make_file(5 * CHUNK + 1), adapter, CHUNK)
    assert scan_file(m, adapter).ok

    adapter.delete(m.chunks[1].storage_ref)
    p = adapter._path(m.chunks[3].storage_ref)
    p.write_bytes(b"\x00" + p.read_bytes()[1:])
    p5 = adapter._path(m.chunks[5].storage_ref)
    p5.write_bytes(p5.read_bytes() + b"extra")

    report = scan_file(m, adapter)
    assert not report.ok
    assert report.missing == [1]
    assert report.corrupt == [3, 5]
    assert report.chunk_count == 6


def test_scan_reports_unreadable_after_retries(make_adapter, make_file):
    adapter = make_adapter()
    m = split_file(make_file(3 * CHUNK), adapter, CHUNK, verify_after_store=False)
    adapter.fault_plan.fail_get_calls = {2, 3, 4}  # chunk 1 fails all 3 attempts
    report = scan_file(m, adapter, retry=FAST)
    assert report.unreadable == [1]
    assert report.missing == report.corrupt == []


# --- retries ---------------------------------------------------------------


def test_transient_put_failures_are_retried(make_adapter, make_file, tmp_path):
    adapter = make_adapter(plan=FaultPlan(fail_put_calls={1, 2, 4}))
    src = make_file(3 * CHUNK)
    m = split_file(src, adapter, CHUNK, retry=FAST)
    assert adapter.put_calls == 6
    assert len(stored_files(adapter.root)) == 3
    assert scan_file(m, adapter).ok


def test_retries_give_up_and_clean_up(make_adapter, make_file):
    adapter = make_adapter(plan=FaultPlan(fail_put_calls={2, 3, 4}))
    with pytest.raises(InjectedFaultError):
        split_file(make_file(3 * CHUNK), adapter, CHUNK, retry=FAST)
    assert stored_files(adapter.root) == []


def test_permanent_errors_are_not_retried():
    calls = []

    def fn():
        calls.append(1)
        raise ObjectTooLargeError("nope")

    with pytest.raises(ObjectTooLargeError):
        call_with_retries(fn, FAST)
    assert len(calls) == 1


def test_backoff_delays_grow_and_cap():
    p = RetryPolicy(attempts=5, base_delay=0.1, max_delay=0.3)
    assert [p.delay_for(i) for i in (1, 2, 3, 4)] == [0.1, 0.2, 0.3, 0.3]


def test_transient_get_failure_retried_during_restore(engine, make_file, tmp_path):
    fid, _ = engine.store_file(make_file(3 * CHUNK + 9))
    engine.adapter.fault_plan.fail_get_calls = {engine.adapter.get_calls + 2}
    out = engine.restore_file(fid, tmp_path / "out.bin")
    assert out.stat().st_size == 3 * CHUNK + 9


def test_latency_injection(make_adapter):
    adapter = make_adapter(plan=FaultPlan(latency_seconds=0.05))
    t0 = time.perf_counter()
    adapter.get(adapter.put(b"x"))
    assert time.perf_counter() - t0 >= 0.09


# --- duplicates and reconciliation ----------------------------------------


def test_lost_ack_creates_duplicate_that_reconcile_removes(tmp_path, make_adapter, store, make_file):
    adapter = make_adapter(plan=FaultPlan(lost_ack_put_calls={2}))
    engine = FileEngine(adapter, store, CHUNK, tmp_path / "staging", retry=FAST)
    src = make_file(3 * CHUNK)
    fid, m = engine.store_file(src)

    assert len(stored_files(adapter.root)) == 4  # 3 chunks + 1 duplicate
    orphans = find_orphans(adapter, store)
    assert len(orphans) == 1
    assert orphans.isdisjoint({c.storage_ref for c in m.chunks})

    report = engine.reconcile()
    assert report.orphans_removed == 1
    assert len(stored_files(adapter.root)) == 3
    out = engine.restore_file(fid, tmp_path / "out.bin")
    assert out.read_bytes() == src.read_bytes()


def test_crash_before_manifest_save_leaves_orphans_reconcile_clears(
    tmp_path, adapter, store, make_file
):
    split_file(make_file(4 * CHUNK), adapter, CHUNK)  # "crash": manifest never saved
    assert len(find_orphans(adapter, store)) == 4
    engine = FileEngine(adapter, store, CHUNK, tmp_path / "staging")
    assert engine.reconcile().orphans_removed == 4
    assert stored_files(adapter.root) == []


def test_reconcile_removes_leftover_temp_files(engine, make_file):
    fid, m = engine.store_file(make_file(1500))
    (engine.adapter.root / "ab").mkdir(exist_ok=True)
    (engine.adapter.root / "ab" / ("ab" + "0" * 30 + ".tmp")).write_bytes(b"half")
    (engine.store.root / f"{new_file_id()}.json.tmp").write_text("{")
    (engine.staging_root / ".shard-xyz.part").write_bytes(b"partial")

    r = engine.reconcile()
    assert (r.storage_temp_removed, r.manifest_temp_removed, r.staging_removed) == (1, 1, 1)
    assert r.orphans_removed == 0
    assert engine.check_file(fid).ok


def test_reconcile_never_touches_referenced_chunks(engine, make_file):
    ids = [engine.store_file(make_file(n))[0] for n in (0, 1, CHUNK, 2 * CHUNK + 3)]
    assert engine.reconcile().orphans_removed == 0
    assert all(engine.check_file(i).ok for i in ids)


# --- engine ----------------------------------------------------------------


def test_engine_full_lifecycle_across_restart(tmp_path, make_file):
    settings = Settings(
        storage_provider="local",
        storage_root=tmp_path / "s",
        staging_root=tmp_path / "st",
        manifest_root=tmp_path / "m",
        local_object_limit_bytes=CAP,
        chunk_size_bytes=CHUNK,
    )
    src = make_file(4321, name="photo.jpg")
    fid, _ = FileEngine.from_settings(settings).store_file(src)

    engine = FileEngine.from_settings(settings)  # "restart"
    [(listed_id, m)] = engine.list_files()
    assert listed_id == fid and m.original_filename == "photo.jpg"
    assert engine.restore_file(fid, tmp_path / "back.jpg").read_bytes() == src.read_bytes()

    engine.delete_file(fid)
    assert engine.list_files() == []
    assert stored_files(tmp_path / "s") == []
    with pytest.raises(UnknownFileError):
        engine.restore_file(fid, tmp_path / "again.jpg")


def test_engine_manifest_save_failure_cleans_chunks(engine, make_file, monkeypatch):
    def boom(*a, **k):
        raise OSError("disk full")

    monkeypatch.setattr(engine.store, "save", boom)
    with pytest.raises(OSError):
        engine.store_file(make_file(3 * CHUNK))
    assert stored_files(engine.adapter.root) == []


def test_list_refs_ignores_foreign_files(adapter):
    ref = adapter.put(b"a")
    (adapter.root / "notes.txt").write_text("x")
    (adapter.root / ref[:2] / "junk").write_text("x")
    assert list(adapter.list_refs()) == [ref]


def test_non_listing_adapter_cannot_reconcile(store):
    class NoList(LocalStorageAdapter):
        @property
        def capabilities(self):
            from app.storage import ProviderCapabilities

            return ProviderCapabilities("nolist", CAP, can_list=False)

    with pytest.raises(NotImplementedError):
        find_orphans(NoList(store.root.parent / "x", CAP), store)


def test_storage_error_hierarchy():
    assert issubclass(InjectedFaultError, StorageError)
