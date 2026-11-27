"""Opt-in 1 GB integration test. Run with SHARD_RUN_LARGE=1.

Uses the real default sizes (10,000,000-byte chunks, 20,000,000-byte cap),
needs about 3 GB of free temp disk, and reports time and memory.
"""

from __future__ import annotations

import hashlib
import random
import shutil
import sys
import time
import tracemalloc

import pytest

from app.services.chunking import split_file
from app.services.integrity import sha256_file
from app.services.reconstruction import reconstruct_file
from app.services.encryption import Keyring
from app.storage import LocalStorageAdapter

SIZE = 1_000_000_000
CHUNK = 10_000_000
CAP = 20_000_000
WRITE_BLOCK = 8 * 1024 * 1024
PYTHON_HEAP_LIMIT = 64 * 1024 * 1024


def _peak_rss_bytes() -> int | None:
    if sys.platform == "win32":
        import ctypes
        from ctypes import wintypes

        class PMC(ctypes.Structure):
            _fields_ = [
                ("cb", wintypes.DWORD),
                ("PageFaultCount", wintypes.DWORD),
                ("PeakWorkingSetSize", ctypes.c_size_t),
                ("WorkingSetSize", ctypes.c_size_t),
                ("QuotaPeakPagedPoolUsage", ctypes.c_size_t),
                ("QuotaPagedPoolUsage", ctypes.c_size_t),
                ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
                ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
                ("PagefileUsage", ctypes.c_size_t),
                ("PeakPagefileUsage", ctypes.c_size_t),
            ]

        pmc = PMC()
        pmc.cb = ctypes.sizeof(PMC)
        k32 = ctypes.WinDLL("kernel32")
        psapi = ctypes.WinDLL("psapi")
        psapi.GetProcessMemoryInfo.argtypes = [
            wintypes.HANDLE, ctypes.POINTER(PMC), wintypes.DWORD
        ]
        k32.GetCurrentProcess.restype = wintypes.HANDLE
        if psapi.GetProcessMemoryInfo(k32.GetCurrentProcess(), ctypes.byref(pmc), pmc.cb):
            return pmc.PeakWorkingSetSize
        return None
    import resource

    return resource.getrusage(resource.RUSAGE_SELF).ru_maxrss * 1024


@pytest.mark.large
def test_one_gigabyte_roundtrip(tmp_path):
    if shutil.disk_usage(tmp_path).free < 3.5 * SIZE:
        pytest.skip("needs about 3.5 GB of free disk in the temp directory")

    src = tmp_path / "synthetic_1GB.bin"
    rng = random.Random(1337)
    h = hashlib.sha256()
    t0 = time.perf_counter()
    with open(src, "wb") as f:
        remaining = SIZE
        while remaining:
            block = rng.randbytes(min(WRITE_BLOCK, remaining))
            f.write(block)
            h.update(block)
            remaining -= len(block)
    source_sha = h.hexdigest()
    t_gen = time.perf_counter() - t0

    adapter = LocalStorageAdapter(tmp_path / "storage", max_object_bytes=CAP)
    keyring = Keyring(tmp_path / "keys")  # encrypted, like the app
    tracemalloc.start()
    try:
        t0 = time.perf_counter()
        manifest = split_file(src, adapter, CHUNK, master=keyring.primary, file_uid="f" * 32)
        t_split = time.perf_counter() - t0

        t0 = time.perf_counter()
        out = reconstruct_file(manifest, adapter, tmp_path / "restored.bin", keyring=keyring)
        t_restore = time.perf_counter() - t0
        _, heap_peak = tracemalloc.get_traced_memory()
    finally:
        tracemalloc.stop()

    try:
        assert len(manifest.chunks) == 100 and manifest.encrypted
        assert manifest.size_bytes == SIZE
        assert manifest.sha256 == source_sha
        assert out.stat().st_size == SIZE
        assert sha256_file(out) == source_sha
        assert heap_peak < PYTHON_HEAP_LIMIT

        rss = _peak_rss_bytes()
        mb = 1024 * 1024
        print(
            f"\n[1 GB] generate {t_gen:.1f}s | split+store+verify {t_split:.1f}s "
            f"({SIZE / t_split / 1e6:.0f} MB/s) | reconstruct+verify {t_restore:.1f}s "
            f"({SIZE / t_restore / 1e6:.0f} MB/s)\n"
            f"[1 GB] Python heap peak during engine: {heap_peak / mb:.1f} MiB | "
            f"process peak RSS: {rss / mb if rss else float('nan'):.1f} MiB"
        )
    finally:
        shutil.rmtree(tmp_path, ignore_errors=True)
