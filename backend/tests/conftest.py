from __future__ import annotations

import os
import random
from pathlib import Path

import pytest

from app.storage import FaultPlan, LocalStorageAdapter

# Small sizes keep the regular suite fast; test_defaults covers the real 10 MB / 20 MB values.
CHUNK = 1_000
CAP = 2_000


def pytest_collection_modifyitems(config, items):
    if os.environ.get("SHARD_RUN_LARGE") == "1":
        return
    skip = pytest.mark.skip(reason="set SHARD_RUN_LARGE=1 to run the 1 GB test")
    for item in items:
        if "large" in item.keywords:
            item.add_marker(skip)


@pytest.fixture
def storage_root(tmp_path: Path) -> Path:
    return tmp_path / "storage"


@pytest.fixture
def adapter(storage_root: Path) -> LocalStorageAdapter:
    return LocalStorageAdapter(storage_root, max_object_bytes=CAP)


@pytest.fixture
def make_adapter(storage_root: Path):
    def _make(cap: int = CAP, plan: FaultPlan | None = None) -> LocalStorageAdapter:
        return LocalStorageAdapter(storage_root, max_object_bytes=cap, fault_plan=plan)

    return _make


@pytest.fixture
def make_file(tmp_path: Path):
    """Write a synthetic file of ``size`` pseudo-random bytes (or given bytes)."""
    counter = iter(range(10_000))

    def _make(size: int = 0, data: bytes | None = None, name: str | None = None) -> Path:
        path = tmp_path / "src" / (name or f"file{next(counter)}.bin")
        path.parent.mkdir(exist_ok=True)
        if data is None:
            data = random.Random(size).randbytes(size)
        path.write_bytes(data)
        return path

    return _make


def stored_files(root: Path) -> list[Path]:
    return [p for p in root.rglob("*") if p.is_file()] if root.exists() else []
