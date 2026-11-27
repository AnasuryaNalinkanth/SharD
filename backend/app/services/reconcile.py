"""Clean up after crashes: orphaned chunks and leftover temp files.

An orphan is a stored object that no saved manifest references. Orphans come
from crashes between storing chunks and saving the manifest, and from writes
whose acknowledgement was lost and then retried.

Run reconciliation only while no upload is in progress (for example at
startup): chunks of an in-flight upload have no saved manifest yet and would
look like orphans. Durable upload jobs pass their pieces as ``keep``.
"""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path

from app.services.manifest_store import ManifestStore
from app.services.reconstruction import STAGING_PREFIX, STAGING_SUFFIX
from app.storage.base import StorageAdapter


@dataclass
class ReconcileReport:
    orphans_removed: int = 0
    storage_temp_removed: int = 0
    manifest_temp_removed: int = 0
    staging_removed: int = 0


def find_orphans(adapter: StorageAdapter, store: ManifestStore, keep: set[str] = frozenset()) -> set[str]:
    if not adapter.capabilities.can_list:
        raise NotImplementedError(f"{adapter.capabilities.name} cannot list objects")
    referenced = {c.storage_ref for _, m in store.items() for c in m.chunks}
    return set(adapter.list_refs()) - referenced - set(keep)


def reconcile(
    adapter: StorageAdapter,
    store: ManifestStore,
    staging_root: Path | str | None = None,
    keep: set[str] = frozenset(),
) -> ReconcileReport:
    report = ReconcileReport()
    report.manifest_temp_removed = store.remove_stale_temp_files()

    remove_tmp = getattr(adapter, "remove_stale_temp_files", None)
    if callable(remove_tmp):
        report.storage_temp_removed = remove_tmp()

    for ref in find_orphans(adapter, store, keep):
        adapter.delete(ref)
        report.orphans_removed += 1

    if staging_root is not None and Path(staging_root).is_dir():
        for p in Path(staging_root).glob(f"{STAGING_PREFIX}*{STAGING_SUFFIX}"):
            p.unlink(missing_ok=True)
            report.staging_removed += 1
    return report
