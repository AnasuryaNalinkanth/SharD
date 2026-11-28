"""Change encryption key: move the library to a new master key.

Every file has its own random content key, stored in its manifest wrapped
(AES-GCM) by a master key. Changing the master key therefore only re-wraps
those small keys; the stored pieces on Discord stay as they are. Optionally,
*full re-encrypt* also gives every file a new content key and uploads every
piece again (much slower; resumable).

Steps, each recorded in ``keys/change/journal.json`` so a crash or exit at
any point resumes where it stopped (``resume_if_needed`` at startup):

1. ``prepare``  The new key (made by ``new_key`` and confirmed by the user
   typing the last 4 characters of its recovery key) joins the keyring.
   Transfers are paused; unfinished uploads are re-wrapped at the end.
2. ``rewrap``   For each encrypted file: unwrap its content key with the key
   it uses now, wrap it with the new key, and write the result to
   ``rewrapped.json`` (a temp file swapped in atomically). Then reload that
   file and check every new wrapped key opens to the same content key.
3. ``swap``     Each manifest is rewritten (atomically, one by one) with its
   new wrapped key, only if it still holds the wrapped key that was
   re-wrapped (so a rename meanwhile is kept). Both keys are on the PC, so a
   half-done swap is readable either way; resuming finishes it.
4. ``primary``  New uploads and the file-list backup use the new key.
5. ``reencrypt`` (full re-encrypt only) New content key and new pieces, file
   by file, with a checkpoint after every piece. Old pieces are deleted only
   after the file's new manifest is saved.
6. ``backup``   The activity log is sealed again with the new key, and every
   file-list entry in #shard-index is uploaded again under it. Entries still
   sealed with an old key are then deleted. If any upload fails, the change
   stops here with the old key kept, and "Try again" continues.
7. ``cleanup``  Old master keys are deleted from this PC. From then on the old
   recovery key opens nothing SharD still keeps.

The old wrapped keys stay in ``rewrapped.json`` until step 7.
"""

from __future__ import annotations

import base64
import dataclasses
import json
import logging
import os
import re
import threading
import time
from pathlib import Path
from typing import TYPE_CHECKING

from cryptography.exceptions import InvalidTag

from app.services.backup import AAD as INDEX_AAD
from app.services.backup import ACTIVITY_KEY, MAGIC as INDEX_MAGIC, TABLE_KEYS
from app.services.chunk_io import read_chunk
from app.services.encryption import FileCipher, MasterKey, MissingKeyError
from app.services.integrity import ChunkCorruptError, sha256_bytes
from app.services.manifest import ChunkEntry
from app.services.retry import call_with_retries
from app.storage.base import StorageError

if TYPE_CHECKING:
    from app.services.library import Library

log = logging.getLogger("shard.rekey")
DEK_CONTEXT = b"shard:dek:v1|"
PHASES = ("prepare", "rewrap", "swap", "primary", "reencrypt", "backup", "cleanup")
LABELS = {
    "prepare": "Getting ready",
    "rewrap": "Locking file keys with the new key",
    "swap": "Saving the new file keys",
    "primary": "Switching to the new key",
    "reencrypt": "Re-encrypting and uploading every file again",
    "backup": "Uploading the file list backup again",
    "cleanup": "Removing the old key",
}


class KeyChangeError(Exception):
    """Something the user can fix (shown as a 400 / 409)."""


def _norm(text: str) -> str:
    return re.sub(r"[\s-]", "", text or "").lower()


def _write_json(path: Path, data) -> None:
    tmp = path.with_suffix(path.suffix + ".tmp")
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(data, f)
        f.flush()
        os.fsync(f.fileno())
    os.replace(tmp, path)


def _read_json(path: Path):
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except FileNotFoundError:
        return None


class KeyChange:
    def __init__(self, library: "Library") -> None:
        self.library = library
        self._lock = threading.Lock()
        self._thread: threading.Thread | None = None
        self._stop = threading.Event()
        self.progress = {"done": 0, "total": 0}
        self.error: str | None = None
        self.last_result: dict | None = None

    # --- paths --------------------------------------------------------------

    @property
    def keyring(self):
        return self.library.engine.keyring

    @property
    def root(self) -> Path:
        p = self.keyring.root / "change"
        p.mkdir(parents=True, exist_ok=True)
        return p

    @property
    def journal_path(self) -> Path:
        return self.root / "journal.json"

    @property
    def pending_path(self) -> Path:
        return self.root / "pending.key"

    @property
    def rewrapped_path(self) -> Path:
        return self.root / "rewrapped.json"

    @property
    def reencrypt_path(self) -> Path:
        return self.root / "reencrypt.json"

    def journal(self) -> dict | None:
        return _read_json(self.journal_path) if self.keyring is not None else None

    def _set_phase(self, j: dict, phase: str) -> None:
        j["phase"] = phase
        j["updated_at"] = time.time()
        _write_json(self.journal_path, j)

    # --- what the UI calls ---------------------------------------------------

    def running(self) -> bool:
        return self._thread is not None and self._thread.is_alive()

    def status(self) -> dict:
        if self.keyring is None:
            return {"available": False, "state": "unavailable"}
        j = self.journal()
        pending = self.pending_path.is_file()
        if self.running():
            state = "running"
        elif j:
            state = "failed" if self.error else "interrupted"
        elif pending:
            state = "pending"
        else:
            state = "idle"
        phase = (j or {}).get("phase")
        return {
            "available": True, "state": state, "phase": phase, "label": LABELS.get(phase or "", ""),
            "full": bool((j or {}).get("full")), "done": self.progress["done"], "total": self.progress["total"],
            "error": self.error, "key_id": self.keyring.primary.key_id,
            "new_key_id": (j or {}).get("new_key_id"), "last": self.last_result,
            "backup_connected": self.library.backup is not None,
        }

    def new_key(self) -> dict:
        """Make the new key and show its recovery key. Nothing changes until
        ``start``; making another one replaces it."""
        if self.keyring is None:
            raise KeyChangeError("Encryption is off, so there is no key to change")
        if self.running() or self.journal():
            raise KeyChangeError("A key change is already under way")
        key = MasterKey.generate()
        tmp = self.pending_path.with_suffix(".tmp")
        tmp.write_bytes(key._raw)
        os.replace(tmp, self.pending_path)
        return {"recovery_key": key.recovery_key(), "key_id": key.key_id}

    def discard(self) -> None:
        if self.journal():
            raise KeyChangeError("The key change has started and can only be finished")
        self.pending_path.unlink(missing_ok=True)

    def _pending(self) -> MasterKey:
        try:
            return MasterKey(self.pending_path.read_bytes())
        except (FileNotFoundError, ValueError):
            raise KeyChangeError("Make a new key first") from None

    def start(self, confirm: str, full: bool = False) -> dict:
        """``confirm`` is the last 4 characters of the new recovery key, which
        proves the user has it before the old one stops working."""
        with self._lock:
            if self.running():
                raise KeyChangeError("A key change is already under way")
            if self.journal():
                raise KeyChangeError("Finish the key change that was interrupted first")
            key = self._pending()
            if len(_norm(confirm)) != 4 or _norm(key.recovery_key())[-4:] != _norm(confirm):
                raise KeyChangeError("Those aren't the last 4 characters of the new recovery key. "
                                     "Check what you saved and type them again.")
            old = [k.key_id for k in self.keyring.all() if k.key_id != key.key_id]
            self.keyring.add(key)
            j = {"new_key_id": key.key_id, "old_key_ids": old, "full": bool(full),
                 "started_at": time.time(), "phase": "prepare"}
            _write_json(self.journal_path, j)
            self.pending_path.unlink(missing_ok=True)
            self.library.record("key_change_started",
                                "Started changing your encryption key" + (" with a full re-encrypt" if full else ""),
                                full=bool(full))
            self._launch()
        return self.status()

    def resume(self) -> dict:
        with self._lock:
            if self.running():
                return self.status()
            if not self.journal():
                raise KeyChangeError("There is no key change to continue")
            self._launch()
        return self.status()

    def resume_if_needed(self) -> bool:
        if self.keyring is None or not self.journal():
            return False
        try:
            self.resume()
            return True
        except KeyChangeError:
            return False

    def stop(self, timeout: float = 10.0) -> None:
        """Library closing: stop after the current step (resumes next time)."""
        self._stop.set()
        t = self._thread
        if t is not None and t.is_alive():
            t.join(timeout)

    def wait(self, timeout: float = 30.0) -> bool:
        t = self._thread
        if t is not None:
            t.join(timeout)
        return not self.running()

    def _launch(self) -> None:
        self._stop.clear()
        self.error = None
        self._thread = threading.Thread(target=self._run, name="shard-key-change", daemon=True)
        self._thread.start()

    # --- the work ----------------------------------------------------------

    def _check(self) -> None:
        if self._stop.is_set():
            raise _Stopped()

    def _run(self) -> None:
        transfers = self.library.transfers
        paused = transfers.pause(timeout=30)
        try:
            if not paused:
                raise KeyChangeError("A transfer didn't stop in time. Wait for it to finish, then press Try again.")
            j = self.journal()
            new = self.keyring.get(j["new_key_id"])
            start = PHASES.index(j["phase"])
            for phase in PHASES[start:]:
                self._check()
                if phase == "reencrypt" and not j.get("full"):
                    continue
                self._set_phase(j, phase)
                getattr(self, f"_do_{phase}")(j, new)
            self.journal_path.unlink(missing_ok=True)
            self.last_result = {"finished_at": time.time(), "key_id": new.key_id, "full": bool(j.get("full"))}
            self.library.record(
                "key_changed",
                "Changed your encryption key" + (" and re-encrypted every file" if j.get("full") else "")
                + ". The old recovery key no longer works.",
                key_id=new.key_id, full=bool(j.get("full")))
        except _Stopped:
            log.info("Key change paused; it continues next time SharD opens")
        except Exception as exc:
            log.exception("Key change stopped")
            self.error = str(exc) or type(exc).__name__
        finally:
            transfers.resume()

    def _do_prepare(self, j: dict, new: MasterKey) -> None:
        self.progress = {"done": 0, "total": 0}

    def _unwrap(self, file_id: str, key_ref: str | None, wrapped: str) -> bytes:
        master = self.keyring.get(key_ref)
        try:
            return master.open(base64.b64decode(wrapped), DEK_CONTEXT + file_id.encode())
        except (InvalidTag, ValueError) as exc:
            raise ChunkCorruptError(f"The key of file {file_id} couldn't be opened") from exc

    def _wrap(self, new: MasterKey, file_id: str, dek: bytes) -> str:
        return base64.b64encode(new.seal(dek, DEK_CONTEXT + file_id.encode())).decode()

    def _do_rewrap(self, j: dict, new: MasterKey) -> None:
        store = self.library.engine.store
        out = _read_json(self.rewrapped_path) or {}
        items = [(fid, m) for fid, m in store.items() if m.encrypted and m.key_ref != new.key_ref]
        self.progress = {"done": 0, "total": len(items)}
        skipped = []
        for fid, m in items:
            self._check()
            prev = out.get(fid)
            if prev and prev["old_wrapped"] == m.wrapped_key:
                self.progress["done"] += 1
                continue
            try:
                dek = self._unwrap(fid, m.key_ref, m.wrapped_key or "")
            except (MissingKeyError, ChunkCorruptError) as exc:  # already unreadable here
                log.warning("Key change skips %s: %s", fid, exc)
                skipped.append(fid)
                continue
            out[fid] = {"old_ref": m.key_ref, "old_wrapped": m.wrapped_key, "new_wrapped": self._wrap(new, fid, dek)}
            self.progress["done"] += 1
        _write_json(self.rewrapped_path, out)
        # verify what was written before anything uses it
        check = _read_json(self.rewrapped_path) or {}
        for fid, rec in check.items():
            if self._unwrap(fid, new.key_ref, rec["new_wrapped"]) != self._unwrap(fid, rec["old_ref"], rec["old_wrapped"]):
                raise KeyChangeError("A new file key didn't match the old one; nothing was changed")
        j["skipped"] = skipped
        _write_json(self.journal_path, j)

    def _swap_one(self, fid: str, rec: dict, new: MasterKey) -> bool:
        lib = self.library
        store = lib.engine.store
        with lib._meta_lock:
            try:
                cur = store.load(fid)
            except Exception:  # deleted meanwhile
                return False
            if cur.key_ref == new.key_ref or cur.wrapped_key != rec["old_wrapped"]:
                return False
            path = store._path(fid)
            st = path.stat()
            store.save(fid, dataclasses.replace(cur, key_ref=new.key_ref, wrapped_key=rec["new_wrapped"]))
            os.utime(path, ns=(st.st_atime_ns, st.st_mtime_ns))  # keep the upload time
        return True

    def _do_swap(self, j: dict, new: MasterKey) -> None:
        recs = _read_json(self.rewrapped_path) or {}
        self.progress = {"done": 0, "total": len(recs)}
        for fid, rec in recs.items():
            self._check()
            self._swap_one(fid, rec, new)
            self.progress["done"] += 1

    def _do_primary(self, j: dict, new: MasterKey) -> None:
        self.keyring.set_primary(new.key_id)
        # files added or changed while steps 2-3 ran
        for _ in range(3):
            left = [(fid, m) for fid, m in self.library.engine.store.items()
                    if m.encrypted and m.key_ref != new.key_ref and fid not in set(j.get("skipped") or [])]
            if not left:
                break
            self._do_rewrap(j, new)
            self._do_swap(j, new)
        self.library.transfers.rewrap_keys(lambda fid, ref, wrapped: self._rewrap_job(fid, ref, wrapped, new))

    def _rewrap_job(self, fid: str, ref: str | None, wrapped: str, new: MasterKey):
        if ref == new.key_ref:
            return ref, wrapped
        try:
            return new.key_ref, self._wrap(new, fid, self._unwrap(fid, ref, wrapped))
        except (MissingKeyError, ChunkCorruptError):
            return ref, wrapped

    # --- full re-encrypt -----------------------------------------------------

    def _do_reencrypt(self, j: dict, new: MasterKey) -> None:
        lib = self.library
        engine = lib.engine
        state = _read_json(self.reencrypt_path) or {"done": [], "current": None}
        done = set(state["done"])
        items = [(fid, m) for fid, m in engine.store.items() if m.encrypted and m.chunks]
        self.progress = {"done": sum(len(m.chunks) for fid, m in items if fid in done),
                         "total": sum(len(m.chunks) for _, m in items)}
        for fid, m in items:
            if fid in done:
                continue
            self._check()
            self._reencrypt_file(fid, m, new, state)
            state["done"].append(fid)
            state["current"] = None
            _write_json(self.reencrypt_path, state)
        self.reencrypt_path.unlink(missing_ok=True)
        lib.record("files_reencrypted", f"Re-encrypted {len(items)} file{'s' if len(items) != 1 else ''} with new content keys",
                   files=len(items))

    def _reencrypt_file(self, fid: str, m, new: MasterKey, state: dict) -> None:
        lib = self.library
        engine = lib.engine
        adapter = engine.adapter_for(m)
        old_cipher = FileCipher(self._unwrap(fid, m.key_ref, m.wrapped_key or ""), fid)
        cur = state.get("current")
        if not cur or cur.get("file_id") != fid or cur.get("old_first") != m.chunks[0].storage_ref:
            dek = os.urandom(32)
            cur = {"file_id": fid, "wrapped": self._wrap(new, fid, dek), "entries": [],
                   "old_first": m.chunks[0].storage_ref}
            state["current"] = cur
            _write_json(self.reencrypt_path, state)
        cipher = FileCipher(self._unwrap(fid, new.key_ref, cur["wrapped"]), fid)
        entries = [ChunkEntry(**e) for e in cur["entries"]]
        for c in m.chunks[len(entries):]:
            self._check()
            data = read_chunk(adapter, c, old_cipher, engine.retry)
            blob = cipher.encrypt(c.sequence, data)
            ref = call_with_retries(lambda: adapter.put(blob), engine.retry)
            if sha256_bytes(call_with_retries(lambda: adapter.get(ref), engine.retry)) != sha256_bytes(blob):
                raise ChunkCorruptError(f"A new piece of {m.original_filename} failed its read-back check")
            entries.append(ChunkEntry(c.sequence, c.offset, c.length, c.sha256, ref))
            cur["entries"] = [dataclasses.asdict(e) for e in entries]
            _write_json(self.reencrypt_path, state)
            self.progress["done"] += 1
        with lib._meta_lock:
            latest = engine.store.load(fid)
            path = engine.store._path(fid)
            st = path.stat()
            engine.store.save(fid, dataclasses.replace(latest, chunks=entries, key_ref=new.key_ref,
                                                       wrapped_key=cur["wrapped"]))
            os.utime(path, ns=(st.st_atime_ns, st.st_mtime_ns))
        lib.chunk_cache.forget(fid)
        from app.services.chunking import delete_refs

        delete_refs(adapter, [c.storage_ref for c in m.chunks])  # old pieces, after the new manifest is saved

    # --- backup and cleanup --------------------------------------------------

    def _do_backup(self, j: dict, new: MasterKey) -> None:
        lib = self.library
        lib.activity.reseal(new)
        backup = lib.backup
        if backup is None:
            return  # local-only library: nothing in #shard-index
        targets = [fid for fid, m in lib.engine.store.items() if backup.needs_backup(m)]
        tables = list(TABLE_KEYS)
        self.progress = {"done": 0, "total": len(targets) + len(tables) + 1}
        failures = 0
        for fid in targets:
            self._check()
            try:
                backup.backup(fid)
            except Exception as exc:
                log.warning("Key change: backup of %s failed: %s", fid, exc)
                failures += 1
            self.progress["done"] += 1
        for key in tables:
            self._check()
            try:
                backup.backup_table(key)
            except Exception as exc:
                log.warning("Key change: backup of %s failed: %s", key, exc)
                failures += 1
            self.progress["done"] += 1
        if failures:
            raise KeyChangeError(
                f"{failures} part{'s' if failures != 1 else ''} of the file list backup couldn't be uploaded to Discord. "
                "Your old key is kept until it works. Check your connection, then press Try again.")
        self._delete_old_index_entries(set(j.get("old_key_ids") or []))
        self.progress["done"] += 1

    def _delete_old_index_entries(self, old_ids: set[str]) -> None:
        """Entries in #shard-index still sealed with an old key (left over from
        an earlier failed delete) would let the old recovery key read the list."""
        backup = self.library.backup
        adapter = backup.adapter
        if not getattr(adapter.capabilities, "can_list", False):
            return
        keep = set(backup._load_refs().values())
        for ref in list(adapter.list_refs()):
            if ref in keep:
                continue
            blob = adapter.get(ref)
            if not blob.startswith(INDEX_MAGIC):
                continue
            key_id = blob[len(INDEX_MAGIC):len(INDEX_MAGIC) + 16].decode("ascii", "replace")
            if key_id in old_ids:
                try:
                    adapter.delete(ref)
                except StorageError as exc:
                    raise KeyChangeError(f"An old file list entry couldn't be deleted from Discord ({exc}). "
                                         "Press Try again.") from None

    def _do_cleanup(self, j: dict, new: MasterKey) -> None:
        lib = self.library
        still = {m.key_ref for _, m in lib.engine.store.items() if m.encrypted} | lib.transfers.key_refs()
        lib.activity.reseal(new)  # entries added during the change
        if lib.backup is not None:
            lib.backup.mark_dirty(ACTIVITY_KEY)
        for kid in j.get("old_key_ids") or []:
            if f"master:{kid}" in still:  # a file the change couldn't open (key missing): keep its key
                continue
            if kid != new.key_id:
                self.keyring.remove(kid)
        self.rewrapped_path.unlink(missing_ok=True)


class _Stopped(Exception):
    pass


__all__ = ["KeyChange", "KeyChangeError", "INDEX_AAD"]
