"""SharD Core facade: store, restore, check, list and delete files.

Ties the splitter, reconstruction, manifest store and reconciliation together
behind one object that the API and desktop app will call.
"""

from __future__ import annotations

from pathlib import Path

from app.core.config import Settings
from app.services.encryption import Keyring
from app.services.chunking import delete_stored_chunks, split_file
from app.services.health import HealthReport, scan_file
from app.services.manifest import Manifest
from app.services.manifest_store import ManifestStore, new_file_id
from app.services.reconcile import ReconcileReport, reconcile
from app.services.reconstruction import reconstruct_file
from app.services.retry import RetryPolicy
from app.storage.base import StorageAdapter, StorageError
from app.storage.local import LocalStorageAdapter


class FileEngine:
    def __init__(
        self,
        adapter: StorageAdapter,
        store: ManifestStore,
        chunk_size: int,
        staging_root: Path | str,
        retry: RetryPolicy = RetryPolicy(),
        read_adapters: dict[str, StorageAdapter] | None = None,
        keyring: Keyring | None = None,
        encrypt: bool = True,
    ) -> None:
        """``adapter`` receives new files. ``read_adapters`` keeps files stored
        earlier with other providers readable and deletable."""
        self.adapter = adapter
        self.adapters = {**(read_adapters or {}), adapter.capabilities.name: adapter}
        self.store = store
        self.chunk_size = chunk_size
        self.staging_root = Path(staging_root)
        self.staging_root.mkdir(parents=True, exist_ok=True)
        self.retry = retry
        self.keyring = keyring
        self.encrypt = encrypt and keyring is not None

    @classmethod
    def from_settings(cls, settings: Settings) -> "FileEngine":
        local = LocalStorageAdapter(
            settings.storage_root, max_object_bytes=settings.local_object_limit_bytes
        )
        store = ManifestStore(settings.manifest_root)
        keyring = Keyring(settings.keyring_root)
        common = {"keyring": keyring, "encrypt": settings.encrypt_chunks}
        if settings.storage_provider == "discord":
            from app.storage.discord import DiscordStorageAdapter

            discord = DiscordStorageAdapter(
                settings.discord_bot_token,
                settings.discord_channel_id,
                max_object_bytes=settings.discord_max_upload_bytes,
            )
            return cls(
                discord, store, settings.chunk_size_bytes, settings.staging_root,
                read_adapters={"local": local}, **common,
            )
        return cls(local, store, settings.chunk_size_bytes, settings.staging_root, **common)

    def adapter_for(self, manifest: Manifest) -> StorageAdapter:
        try:
            return self.adapters[manifest.provider]
        except KeyError:
            raise StorageError(
                f"This file is stored with '{manifest.provider}', which is not configured"
            ) from None

    def store_file(self, source: Path | str, filename: str | None = None) -> tuple[str, Manifest]:
        """Split, store and verify ``source``. The file only becomes visible
        (manifest saved) once every chunk is stored and verified."""
        file_id = new_file_id()
        manifest = split_file(
            source,
            self.adapter,
            self.chunk_size,
            original_filename=filename,
            retry=self.retry,
            master=self.keyring.primary if self.encrypt else None,
            file_uid=file_id,
        )
        try:
            self.store.save(file_id, manifest)
        except BaseException:
            delete_stored_chunks(manifest, self.adapter)
            raise
        return file_id, manifest

    def restore_file(self, file_id: str, dest: Path | str, overwrite: bool = False, peer=None) -> Path:
        """``peer``: optional ``PeerSource`` factory ``(file_id, manifest) -> source``."""
        manifest = self.store.load(file_id)
        return reconstruct_file(
            manifest,
            self.adapter_for(manifest),
            dest,
            staging_dir=self.staging_root,
            overwrite=overwrite,
            retry=self.retry,
            keyring=self.keyring,
            peer=peer(file_id, manifest) if peer is not None else None,
        )

    def check_file(self, file_id: str) -> HealthReport:
        manifest = self.store.load(file_id)
        return scan_file(manifest, self.adapter_for(manifest), retry=self.retry, keyring=self.keyring)

    def list_files(self) -> list[tuple[str, Manifest]]:
        return list(self.store.items())

    def delete_file(self, file_id: str) -> None:
        """Remove the manifest first so a crash mid-delete leaves only
        orphans (cleaned by reconcile), never a visible file with holes."""
        manifest = self.store.load(file_id)
        adapter = self.adapter_for(manifest)
        self.store.delete(file_id)
        delete_stored_chunks(manifest, adapter)

    def reconcile(self, include_remote: bool = False, keep: set[str] = frozenset()) -> ReconcileReport:
        """Clean local leftovers. Remote providers are skipped unless asked:
        another install sharing the same Discord channel would have chunks this
        install has no manifest for, and they must not be deleted. ``keep`` holds
        pieces of unfinished uploads, which have no manifest yet."""
        total = ReconcileReport()
        targets = [a for n, a in self.adapters.items() if include_remote or n == "local"]
        for i, adapter in enumerate(targets):
            r = reconcile(adapter, self.store, self.staging_root if i == 0 else None, keep=keep)
            total.orphans_removed += r.orphans_removed
            total.storage_temp_removed += r.storage_temp_removed
            total.manifest_temp_removed += r.manifest_temp_removed
            total.staging_removed += r.staging_removed
        if not targets:  # still clear staging and manifest temp files
            r = ReconcileReport()
            r.manifest_temp_removed = self.store.remove_stale_temp_files()
            total.manifest_temp_removed += r.manifest_temp_removed
        return total
