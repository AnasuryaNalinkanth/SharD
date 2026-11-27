"""Local filesystem storage adapter with a simulated object cap.

Objects live under ``root/<first two hex chars>/<ref>``. References are
server-generated UUID hex strings, and any other value is rejected, so a
crafted reference cannot escape ``root``.

``FaultPlan`` makes failures deterministic for tests and demos. Call numbers
are 1-based and counted per operation:

- ``fail_put_calls`` / ``fail_get_calls``: raise a transient error, nothing stored.
- ``lost_ack_put_calls``: store the object, then raise anyway, like a network
  drop after the provider accepted the write. A retry creates a duplicate,
  which reconciliation later finds as an orphan.
- ``corrupt_get_calls``: return the object with its first byte flipped.
- ``latency_seconds``: sleep before every put and get.
"""

from __future__ import annotations

import os
import re
import time
import uuid
from collections.abc import Iterator
from dataclasses import dataclass, field
from pathlib import Path

from app.storage.base import (
    ObjectNotFoundError,
    ObjectTooLargeError,
    ProviderCapabilities,
    StorageAdapter,
    StorageError,
    TransientStorageError,
)

_REF_RE = re.compile(r"^[0-9a-f]{32}$")
_TMP_SUFFIX = ".tmp"


class InjectedFaultError(TransientStorageError):
    """A failure raised on purpose by a FaultPlan."""


@dataclass
class FaultPlan:
    fail_put_calls: set[int] = field(default_factory=set)
    lost_ack_put_calls: set[int] = field(default_factory=set)
    fail_get_calls: set[int] = field(default_factory=set)
    corrupt_get_calls: set[int] = field(default_factory=set)
    latency_seconds: float = 0.0


class LocalStorageAdapter(StorageAdapter):
    def __init__(
        self,
        root: Path | str,
        max_object_bytes: int,
        fault_plan: FaultPlan | None = None,
    ) -> None:
        if max_object_bytes <= 0:
            raise ValueError("max_object_bytes must be positive")
        self.root = Path(root).resolve()
        self.root.mkdir(parents=True, exist_ok=True)
        self._caps = ProviderCapabilities(
            name="local", max_object_bytes=max_object_bytes, can_list=True
        )
        self.fault_plan = fault_plan or FaultPlan()
        self.put_calls = 0
        self.get_calls = 0

    @property
    def capabilities(self) -> ProviderCapabilities:
        return self._caps

    def _path(self, ref: str) -> Path:
        if not isinstance(ref, str) or not _REF_RE.fullmatch(ref):
            raise StorageError(f"Invalid storage reference: {ref!r}")
        return self.root / ref[:2] / ref

    def _delay(self) -> None:
        if self.fault_plan.latency_seconds > 0:
            time.sleep(self.fault_plan.latency_seconds)

    def put(self, data: bytes) -> str:
        self.put_calls += 1
        call = self.put_calls
        if len(data) > self._caps.max_object_bytes:
            raise ObjectTooLargeError(
                f"Object of {len(data)} bytes exceeds cap of {self._caps.max_object_bytes}"
            )
        self._delay()
        if call in self.fault_plan.fail_put_calls:
            raise InjectedFaultError(f"Injected put failure on call {call}")

        ref = uuid.uuid4().hex
        path = self._path(ref)
        path.parent.mkdir(exist_ok=True)
        tmp = path.with_name(path.name + _TMP_SUFFIX)
        try:
            with open(tmp, "wb") as f:
                f.write(data)
                f.flush()
                os.fsync(f.fileno())
            os.replace(tmp, path)
        except BaseException:
            tmp.unlink(missing_ok=True)
            raise

        if call in self.fault_plan.lost_ack_put_calls:
            raise InjectedFaultError(f"Injected lost acknowledgement on put call {call}")
        return ref

    def get(self, ref: str) -> bytes:
        self.get_calls += 1
        call = self.get_calls
        path = self._path(ref)
        self._delay()
        if call in self.fault_plan.fail_get_calls:
            raise InjectedFaultError(f"Injected get failure on call {call}")
        try:
            data = path.read_bytes()
        except FileNotFoundError as exc:
            raise ObjectNotFoundError(ref) from exc
        if call in self.fault_plan.corrupt_get_calls and data:
            data = bytes([data[0] ^ 0xFF]) + data[1:]
        return data

    def delete(self, ref: str) -> None:
        self._path(ref).unlink(missing_ok=True)

    def exists(self, ref: str) -> bool:
        return self._path(ref).is_file()

    def list_refs(self) -> Iterator[str]:
        for bucket in self.root.iterdir():
            if not bucket.is_dir():
                continue
            for p in bucket.iterdir():
                if p.is_file() and _REF_RE.fullmatch(p.name) and p.name[:2] == bucket.name:
                    yield p.name

    def remove_stale_temp_files(self) -> int:
        """Delete half-written ``.tmp`` objects left by a crash. Returns count."""
        removed = 0
        for p in self.root.glob(f"*/*{_TMP_SUFFIX}"):
            p.unlink(missing_ok=True)
            removed += 1
        return removed

    def health_check(self) -> bool:
        return self.root.is_dir() and os.access(self.root, os.R_OK | os.W_OK)
