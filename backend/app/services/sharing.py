"""Share links: send a file to anyone with SharD, like a Google Photos link.

Owner side (``Sharing.create``):

1. The owner's bot creates a private channel ``#shard-link-xxxxxxxx`` that
   only the bot can see, and a webhook in it.
2. A fresh random 256-bit *link key* is made. Each piece of the file is read
   (and decrypted with the owner's own key), encrypted again with the link
   key (AES-256-GCM, bound to the share id and piece number) and posted
   through the webhook. The owner's own keys never leave the PC.
3. A *bundle* (name, size, SHA-256s, piece message ids, thumbnail, expiry) is
   sealed with the link key and posted the same way.
4. The link is ``shard://link/<webhook id>/<webhook token>/<bundle id>#<key>``.
   Anyone holding it can read the file; nobody else can (not Discord either,
   unless the link itself is pasted somewhere Discord reads).

The webhook token lets SharD fetch fresh, signed download URLs at any time
without a bot, so the link keeps working while the owner's PC is off.
Revoking deletes the webhook (the link dies at once) and the channel.
Links are revoked automatically after the number of days the owner picks
(1 to 30, default 30), the next time the owner's SharD runs; the recipient's SharD also refuses an expired link.

Recipient side (``ReceivedLinks``): open the link, preview it (pieces are
fetched and checked one at a time), and *Add to my SharD*, which downloads,
verifies the whole file and uploads it through the recipient's own storage
with their own key. That copy is theirs and is not affected by the link
being revoked.

A link can hold several files (a folder, or a selection): bundle version 2
lists them with their paths, each with its own cipher id. The part after
``#`` can be the plain key, the key locked with a password, or the key sealed
to one person's SharD ID (see ``link_keys.py``).
"""

from __future__ import annotations

import base64
import hashlib
import io
import json
import logging
import mimetypes
import os
import re
import threading
import time
import uuid
from collections.abc import Callable
from pathlib import Path

from cryptography.exceptions import InvalidTag
from cryptography.hazmat.primitives.ciphers.aead import AESGCM

from app.services.activity import quoted, short_date
from app.services.chunk_io import cipher_for, read_chunk
from app.services.encryption import KEY_BYTES, NONCE_BYTES, FileCipher
from app.services.integrity import is_sha256_hex
from app.services.link_keys import (
    LinkLockedError, b64u, fingerprint, kind_of, lock_for_person, lock_with_password, my_id, parse_id, unb64u,
    unlock,
)
from app.services.manifest import ENCRYPTION_AES_GCM, ChunkEntry, Manifest
from app.services.reconstruction import reconstruct_file
from app.services.retry import RetryPolicy, call_with_retries
from app.services.streaming import RangeReader
from app.services.thumbnails import ThumbnailCache
from app.storage.base import StorageError
from app.storage.discord_links import LinkGoneError, LinkHost, WebhookClient

log = logging.getLogger("shard.sharing")

LINK_DAYS = 30  # default and longest life of a link
MIN_LINK_DAYS = 1
DAY = 86_400
BUNDLE_MAGIC = b"SHDL1"
BUNDLE_AAD = b"shard:link:v1"
MAX_BUNDLE_BYTES = 8 * 1024 * 1024
MAX_LINK_FILES = 1000
MAX_LINK_THUMBS = 150  # thumbnails carried in one bundle (they make it bigger)
BUNDLE_BUDGET = 6 * 1024 * 1024  # leave room under MAX_BUNDLE_BYTES
BUNDLE_CACHE_SECONDS = 60
_LINK_RE = re.compile(
    r"^shard://link/(\d{1,20})/([A-Za-z0-9_.\-]{20,120})/(\d{1,20})"
    r"#([A-Za-z0-9_\-]{43}|[pr]\.[A-Za-z0-9_\-]{100,130})$"
)
_HEX32 = re.compile(r"^[0-9a-f]{32}$")
LINK_RETRY = RetryPolicy(attempts=4, base_delay=0.5, max_delay=4.0)


class SharingError(Exception):
    """Something the user can fix (shown as a 400)."""


class BadLinkError(SharingError):
    pass


def _b64url(raw: bytes) -> str:
    return base64.urlsafe_b64encode(raw).decode().rstrip("=")


def make_link(webhook_id: str, token: str, bundle_id: str, key: bytes | str) -> str:
    """``key`` is the raw link key, or an already made fragment (password / person)."""
    frag = key if isinstance(key, str) else _b64url(key)
    return f"shard://link/{webhook_id}/{token}/{bundle_id}#{frag}"


def parse_link_parts(text: str) -> tuple[str, str, str, str]:
    """``(webhook id, webhook token, bundle message id, the part after #)``."""
    text = (text or "").strip().strip("<>").strip()
    m = _LINK_RE.fullmatch(text)
    if not m:
        raise BadLinkError("That isn't a SharD link. It starts with shard://link/")
    return m.group(1), m.group(2), m.group(3), m.group(4)


def parse_link(text: str) -> tuple[str, str, str, bytes]:
    """``(webhook id, webhook token, bundle message id, link key)`` for a link
    whose key is in plain form."""
    hook_id, token, bundle_id, frag = parse_link_parts(text)
    if kind_of(frag) != "plain":
        raise BadLinkError("This link is locked")
    key = unb64u(frag)
    if len(key) != KEY_BYTES:
        raise BadLinkError("That SharD link is incomplete")
    return hook_id, token, bundle_id, key


def seal_bundle(key: bytes, bundle: dict) -> bytes:
    nonce = os.urandom(NONCE_BYTES)
    return BUNDLE_MAGIC + nonce + AESGCM(key).encrypt(nonce, json.dumps(bundle).encode(), BUNDLE_AAD)


def open_bundle(key: bytes, blob: bytes) -> dict:
    if not blob.startswith(BUNDLE_MAGIC) or len(blob) > MAX_BUNDLE_BYTES:
        raise BadLinkError("This link doesn't point to a SharD file")
    body = blob[len(BUNDLE_MAGIC):]
    try:
        data = AESGCM(key).decrypt(body[:NONCE_BYTES], body[NONCE_BYTES:], BUNDLE_AAD)
        bundle = json.loads(data)
    except (InvalidTag, ValueError):
        raise BadLinkError("This link's key doesn't match (it may have been copied incompletely)") from None
    if not isinstance(bundle, dict) or bundle.get("v") not in (1, 2) or not _HEX32.fullmatch(str(bundle.get("share_id", ""))):
        raise BadLinkError("This link was made by a newer SharD")
    if bundle["v"] == 1:  # one file, described at the top level
        bundle = {**bundle, "v": 2, "title": bundle.get("name"),
                  "files": [{**{k: bundle.get(k) for k in ("name", "size", "sha256", "chunk_size", "chunks",
                                                         "mime", "thumbnail")},
                             "path": bundle.get("name"), "uid": bundle["share_id"]}]}
    files = bundle.get("files")
    if not isinstance(files, list) or not files or not all(isinstance(f, dict) for f in files):
        raise BadLinkError("This link's file list is damaged")
    return bundle


def bundle_manifest(bundle: dict, key: bytes, master, index: int = 0) -> Manifest:
    """A normal encrypted manifest for one file of the link, with the link
    key wrapped under *this* user's master key, so the usual restore and
    streaming code can read it. Refs are the webhook message ids."""
    try:
        f = bundle["files"][index]
        uid = str(f["uid"])
    except (IndexError, KeyError, TypeError):
        raise BadLinkError("This link has no such file") from None
    wrapped = base64.b64encode(master.seal(key, b"shard:dek:v1|" + uid.encode())).decode()
    try:
        chunks = [
            ChunkEntry(sequence=int(c["sequence"]), offset=int(c["offset"]), length=int(c["length"]),
                       sha256=str(c["sha256"]), storage_ref=str(c["message_id"]))
            for c in f["chunks"]
        ]
        m = Manifest(
            original_filename=str(f["name"])[:255], size_bytes=int(f["size"]),
            sha256=str(f["sha256"]), chunk_size=int(f["chunk_size"]), provider="link",
            chunks=chunks, encryption_scheme=ENCRYPTION_AES_GCM, key_ref=master.key_ref,
            wrapped_key=wrapped, file_uid=uid,
        )
        m.validate()
    except (KeyError, TypeError, ValueError) as exc:
        raise BadLinkError(f"This link's file list is damaged: {exc}") from None
    return m


def _read_json(path: Path) -> dict:
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
        return data if isinstance(data, dict) else {}
    except (FileNotFoundError, ValueError):
        return {}


def _write_json(path: Path, data: dict) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(".tmp")
    tmp.write_text(json.dumps(data, indent=1), encoding="utf-8")
    os.replace(tmp, path)


def default_host_factory(config_path: Path) -> Callable[[], tuple[LinkHost, str]]:
    def make() -> tuple[LinkHost, str]:
        from app.core.user_config import UserConfig

        cfg = UserConfig.load(config_path)
        if cfg.storage_provider != "discord" or not (cfg.discord_bot_token and cfg.discord_guild_id):
            raise SharingError("Share links need your Discord bot. Connect it on the Storage screen first.")
        return LinkHost(cfg.discord_bot_token), cfg.discord_guild_id

    return make


class Sharing:
    """Links this user made (``shares.json``) and links they opened
    (``received_links.json``), both in the user's folder."""

    def __init__(self, library, root: Path | str) -> None:
        self.library = library
        self.root = Path(root)
        self.shares_path = self.root / "shares.json"
        self.received_path = self.root / "received_links.json"
        self.received_thumbs = self.root / "received_thumbnails"
        self.host_factory: Callable[[], tuple[LinkHost, str]] = default_host_factory(self.root / "config.json")
        self.webhook_factory: Callable[[str, str], WebhookClient] = WebhookClient
        self.now: Callable[[], float] = time.time
        self.owner_name: Callable[[], str] = lambda: ""
        self._lock = threading.Lock()
        self._bundles: dict[str, tuple[float, dict, bytes]] = {}
        self._stop = threading.Event()

    def start_sweeper(self, every: float = 3600.0) -> None:
        """Revoke expired links now and then hourly, while this library is open."""

        def loop() -> None:
            while True:
                try:
                    self.sweep()
                except Exception as exc:
                    log.warning("Link sweep failed: %s", exc)
                if self._stop.wait(every):
                    return

        threading.Thread(target=loop, name="shard-link-sweep", daemon=True).start()

    def stop(self) -> None:
        self._stop.set()

    # --- links I made -------------------------------------------------------

    def _shares(self) -> dict:
        return _read_json(self.shares_path)

    def _public_share(self, sid: str, rec: dict) -> dict:
        return {
            "id": sid, "file_id": rec["file_id"], "name": rec["name"], "size": rec["size"],
            "count": rec.get("count", 1), "protection": rec.get("protection", "plain"),
            "recipient": rec.get("recipient", ""),
            "created_at": rec["created_at"], "expires_at": rec["expires_at"],
            "link": make_link(rec["webhook_id"], rec["webhook_token"], rec["bundle_id"],
                              rec.get("fragment") or base64.b64decode(rec["key"])),
        }

    def list_shares(self) -> list[dict]:
        live = [(sid, r) for sid, r in self._shares().items() if not sid.startswith("_")]
        return sorted((self._public_share(s, r) for s, r in live), key=lambda x: -x["created_at"])

    def create(self, file_id: str, on_progress: Callable[[int, int], None] | None = None,
               days: int = LINK_DAYS, password: str | None = None, to: str | None = None) -> dict:
        """One file. See ``create_many``."""
        return self.create_many([file_id], [], days=days, password=password, to=to, on_progress=on_progress)

    def create_many(self, file_ids: list[str], folder_ids: list[str], days: int = LINK_DAYS,
                    password: str | None = None, to: str | None = None,
                    on_progress: Callable[[int, int], None] | None = None) -> dict:
        """Make a link to files and/or folders (a snapshot of what is in them
        now), revoked automatically after ``days`` (1 to 30). ``password``
        locks it with a password; ``to`` (a SharD ID) makes it openable only
        by that person."""
        if not isinstance(days, int) or not MIN_LINK_DAYS <= days <= LINK_DAYS:
            raise SharingError(f"A link can last {MIN_LINK_DAYS} to {LINK_DAYS} days")
        if password and to:
            raise SharingError("Choose a password or a person, not both")
        recipient_pub, recipient = (None, "")
        if to:
            try:
                recipient_pub, recipient = parse_id(to)
            except ValueError as exc:
                raise SharingError(str(exc)) from None
            recipient = recipient or self._contact_name(recipient_pub)
        if password:
            try:
                lock_with_password(b"\0" * KEY_BYTES, password)  # check it before any work
            except ValueError as exc:
                raise SharingError(str(exc)) from None
        engine = self.library.engine
        for fid in file_ids:
            m = engine.store.load(fid)
            if m.trashed_at is not None or self.library._in_trash(m):
                raise SharingError("Restore the file from the trash before sharing it")
            if m.version_of:
                raise SharingError("Restore that older version before sharing it")
        items = self.library.zip_items(file_ids, folder_ids)
        if not items:
            raise SharingError("There is nothing to share in that folder")
        if len(items) > MAX_LINK_FILES:
            raise SharingError(f"One link can hold up to {MAX_LINK_FILES} files")
        manifests = [(fid, arc, engine.store.load(fid)) for fid, arc in items]
        total_chunks = sum(len(m.chunks) for _, _, m in manifests)
        if total_chunks * 200 + len(manifests) * 400 > BUNDLE_BUDGET:
            raise SharingError("That is too much for one link. Share fewer files or a smaller folder.")
        if len(items) == 1 and not folder_ids:
            title = manifests[0][2].original_filename
        elif len(folder_ids) == 1 and not file_ids:
            title = self.library.folders.get(folder_ids[0])["name"]
        else:
            title = f"{len(items)} files"

        host, guild = self.host_factory()
        share_id = uuid.uuid4().hex
        key = AESGCM.generate_key(bit_length=256)
        channel = host.create_link_channel(guild)
        try:
            hook_id, hook_token = host.create_webhook(channel)
            hook = self.webhook_factory(hook_id, hook_token)
            files, done = [], 0
            for i, (fid, arc, m) in enumerate(manifests):
                uid = share_id if i == 0 else f"{share_id}.{i}"
                source = engine.adapter_for(m)
                mine = cipher_for(m, engine.keyring)
                out = FileCipher(key, uid)
                pieces = []
                for c in m.chunks:
                    data = read_chunk(source, c, mine, engine.retry)
                    blob = out.encrypt(c.sequence, data)
                    mid = call_with_retries(lambda: hook.post(blob), LINK_RETRY)
                    pieces.append({"sequence": c.sequence, "offset": c.offset, "length": c.length,
                                   "sha256": c.sha256, "message_id": mid})
                    done += 1
                    if on_progress:
                        on_progress(done, total_chunks)
                thumb = self.library.thumbs.path(fid)
                files.append({
                    "name": m.original_filename, "path": arc, "uid": uid, "size": m.size_bytes,
                    "sha256": m.sha256, "chunk_size": m.chunk_size, "chunks": pieces,
                    "mime": mimetypes.guess_type(m.original_filename)[0] or "application/octet-stream",
                    "thumbnail": base64.b64encode(thumb.read_bytes()).decode()
                    if thumb.is_file() and i < MAX_LINK_THUMBS else None,
                })
            created = self.now()
            bundle = {
                "v": 2, "share_id": share_id, "title": title, "files": files,
                "from": self.owner_name(), "to": recipient, "created_at": created,
                "expires_at": created + days * DAY,
            }
            sealed = seal_bundle(key, bundle)
            if len(sealed) > MAX_BUNDLE_BYTES:
                raise SharingError("That is too much for one link. Share fewer files or a smaller folder.")
            bundle_id = call_with_retries(lambda: hook.post(sealed), LINK_RETRY)
        except BaseException:
            try:
                host.delete_channel(channel)
            except Exception as exc:  # retried by sweep
                log.warning("Could not delete unfinished link channel: %s", exc)
                self._remember_channel(channel)
            raise
        if password:
            fragment, protection = lock_with_password(key, password), "password"
        elif recipient_pub:
            fragment, protection = lock_for_person(key, recipient_pub), "person"
        else:
            fragment, protection = _b64url(key), "plain"
        rec = {"file_id": manifests[0][0], "file_ids": [fid for fid, _, _ in manifests], "name": title,
               "size": sum(m.size_bytes for _, _, m in manifests), "count": len(manifests),
               "protection": protection, "recipient": recipient, "fragment": fragment,
               "channel_id": channel, "webhook_id": hook_id, "webhook_token": hook_token,
               "bundle_id": bundle_id, "created_at": created, "expires_at": bundle["expires_at"]}
        if protection == "plain":
            rec["key"] = base64.b64encode(key).decode()
        from app.peer.crypto import link_psk

        # lets the person who opens the link fetch pieces straight from this PC
        # while it's on (only this derived key is kept, never the link key itself)
        rec["peer_key"] = base64.b64encode(link_psk(key, share_id)).decode()
        with self._lock:
            shares = self._shares()
            shares[share_id] = rec
            _write_json(self.shares_path, shares)
        how = {"password": " with a password", "person": f" with {recipient or 'one person'} only",
               "plain": " as a link"}[protection]
        self._record("share_created", f"Shared {quoted(title)}{how}, expires {short_date(rec['expires_at'])}",
                     share_id=share_id, protection=protection, files=rec["file_ids"][:50],
                     expires_at=rec["expires_at"])
        return self._public_share(share_id, rec)

    def _record(self, type_: str, text: str, **details) -> None:
        record = getattr(self.library, "record", None)
        if callable(record):
            record(type_, text, **details)

    # --- SharD ID and contacts ------------------------------------------------

    @property
    def contacts_path(self) -> Path:
        return self.root / "contacts.json"

    def my_id(self) -> dict:
        master = self.library.engine.keyring.primary
        text = my_id(master, self.owner_name())
        pub, _ = parse_id(text)
        return {"id": text, "fingerprint": fingerprint(pub)}

    def contacts(self) -> list[dict]:
        out = []
        for pub_b64, c in _read_json(self.contacts_path).items():
            try:
                pub = unb64u(pub_b64)
            except ValueError:
                continue
            out.append({"id": f"shard://id/{pub_b64}", "name": c.get("name", ""),
                        "fingerprint": fingerprint(pub), "added_at": c.get("added_at", 0)})
        return sorted(out, key=lambda c: c["name"].casefold())

    def _contact_name(self, pub: bytes) -> str:
        return _read_json(self.contacts_path).get(b64u(pub), {}).get("name", "")

    def add_contact(self, text: str, name: str = "") -> dict:
        try:
            pub, given = parse_id(text)
        except ValueError as exc:
            raise SharingError(str(exc)) from None
        name = (name or given or "Someone").strip()[:60]
        with self._lock:
            data = _read_json(self.contacts_path)
            data[b64u(pub)] = {"name": name, "added_at": self.now()}
            _write_json(self.contacts_path, data)
        return next(c for c in self.contacts() if c["id"] == f"shard://id/{b64u(pub)}")

    def remove_contact(self, text: str) -> None:
        try:
            pub, _ = parse_id(text)
        except ValueError as exc:
            raise SharingError(str(exc)) from None
        with self._lock:
            data = _read_json(self.contacts_path)
            if data.pop(b64u(pub), None) is None:
                raise KeyError(text)
            _write_json(self.contacts_path, data)

    def _remember_channel(self, channel_id: str) -> None:
        with self._lock:
            shares = self._shares()
            left = set(shares.get("_channels_to_delete", []))
            left.add(channel_id)
            shares["_channels_to_delete"] = sorted(left)
            _write_json(self.shares_path, shares)

    def revoke(self, share_id: str, expired: bool = False) -> None:
        """Delete the webhook (the link stops working everywhere), then the
        channel with the pieces. If Discord can't be reached, nothing changes
        and the error is shown, so a link never looks revoked when it isn't."""
        rec = self._shares().get(share_id)
        if not rec or share_id.startswith("_"):
            raise KeyError(share_id)
        hook = self.webhook_factory(rec["webhook_id"], rec["webhook_token"])
        try:
            call_with_retries(hook.delete_webhook, LINK_RETRY)
        finally:
            close = getattr(hook, "close", None)
            if callable(close):
                close()
        with self._lock:
            shares = self._shares()
            shares.pop(share_id, None)
            _write_json(self.shares_path, shares)
        self._remember_channel(rec["channel_id"])
        if expired:
            self._record("share_expired", f"The link to {quoted(rec['name'])} expired and was turned off",
                         share_id=share_id)
        else:
            self._record("share_revoked", f"Turned off the link to {quoted(rec['name'])}", share_id=share_id)
        self._delete_leftover_channels()

    def _delete_leftover_channels(self) -> None:
        pending = self._shares().get("_channels_to_delete", [])
        if not pending:
            return
        try:
            host, _ = self.host_factory()
        except SharingError:
            return
        done = set()
        for ch in pending:
            try:
                host.delete_channel(ch)
                done.add(ch)
            except StorageError as exc:
                log.warning("Could not delete link channel %s: %s", ch, exc)
        with self._lock:
            shares = self._shares()
            shares["_channels_to_delete"] = [c for c in shares.get("_channels_to_delete", []) if c not in done]
            if not shares["_channels_to_delete"]:
                shares.pop("_channels_to_delete")
            _write_json(self.shares_path, shares)

    def sweep(self) -> int:
        """Revoke links past their 30 days; finish deleting old channels."""
        revoked = 0
        now = self.now()
        for sid, rec in list(self._shares().items()):
            if sid.startswith("_") or rec.get("expires_at", 0) > now:
                continue
            try:
                self.revoke(sid, expired=True)
                revoked += 1
            except Exception as exc:  # tried again next sweep
                log.warning("Could not revoke expired link %s: %s", sid, exc)
        try:
            self._delete_leftover_channels()
        except Exception as exc:
            log.warning("Link channel cleanup failed: %s", exc)
        return revoked

    # --- links I opened -----------------------------------------------------

    def _received(self) -> dict:
        return _read_json(self.received_path)

    def _fetch(self, link: str, fresh: bool = False) -> tuple[dict, bytes, WebhookClient]:
        hook_id, token, bundle_id, key = parse_link(link)
        hook = self.webhook_factory(hook_id, token)
        cache_key = hashlib.sha256(link.encode()).hexdigest()
        hit = self._bundles.get(cache_key)
        if hit and not fresh and self.now() - hit[0] < BUNDLE_CACHE_SECONDS:
            return hit[1], key, hook
        try:
            blob = call_with_retries(lambda: hook.get(bundle_id), LINK_RETRY)
        except LinkGoneError:
            raise SharingError("This link was revoked or has expired") from None
        bundle = open_bundle(key, blob)
        if float(bundle.get("expires_at") or 0) <= self.now():
            raise SharingError("This link has expired")
        self._bundles[cache_key] = (self.now(), bundle, key)
        return bundle, key, hook

    def _public_received(self, rid: str, rec: dict) -> dict:
        files = rec.get("files") or [{"name": rec["name"], "path": rec["name"], "size": rec["size"], "mime": rec["mime"]}]
        return {
            "id": rid, "name": rec["name"], "size": rec["size"], "mime": rec["mime"],
            "from": rec.get("from", ""), "expires_at": rec["expires_at"], "opened_at": rec["opened_at"],
            "expired": rec["expires_at"] <= self.now(), "saved_file_id": rec.get("saved_file_id"),
            "has_thumbnail": self.thumbnail_path(rid).is_file(),
            "count": len(files), "protection": rec.get("protection", "plain"),
            "files": [{**f, "index": i, "has_thumbnail": self.thumbnail_path(rid, i).is_file()}
                      for i, f in enumerate(files)],
        }

    def _thumbs(self) -> ThumbnailCache:
        return ThumbnailCache(self.received_thumbs)

    @staticmethod
    def _item_id(rid: str, index: int) -> str:
        return rid if index == 0 else hashlib.sha256(f"{rid}:{index}".encode()).hexdigest()[:32]

    def thumbnail_path(self, rid: str, index: int = 0) -> Path:
        if not _HEX32.fullmatch(rid or "") or not isinstance(index, int) or index < 0:
            return self.received_thumbs / "-"
        return self.received_thumbs / f"{self._item_id(rid, index)}.webp"

    def open_link(self, link: str, password: str | None = None) -> dict:
        """Open a link (asking for its password, or checking it was sent to
        this user). What is kept locally is the link with its key unlocked."""
        hook_id, token, bundle_id, frag = parse_link_parts(link)
        try:
            key = unlock(frag, password, self.library.engine.keyring.all())
        except ValueError as exc:
            raise BadLinkError(str(exc)) from None
        protection = kind_of(frag)
        link = make_link(hook_id, token, bundle_id, key)
        bundle, _, _ = self._fetch(link, fresh=True)
        rid = bundle["share_id"]
        files = []
        for f in bundle["files"][:MAX_LINK_FILES]:
            try:
                files.append({"name": str(f["name"])[:255], "path": str(f.get("path") or f["name"])[:1024],
                              "size": int(f["size"]),
                              "mime": str(f.get("mime") or "application/octet-stream")[:100]})
            except (KeyError, TypeError, ValueError):
                raise BadLinkError("This link's file list is damaged") from None
        with self._lock:
            received = self._received()
            rec = received.get(rid, {})
            rec.update({
                "link": link, "name": str(bundle.get("title") or files[0]["name"])[:255],
                "size": sum(f["size"] for f in files), "from": str(bundle.get("from") or "")[:100],
                "mime": files[0]["mime"] if len(files) == 1 else "inode/directory",
                "files": files, "protection": protection,
                "expires_at": float(bundle["expires_at"]), "opened_at": rec.get("opened_at", self.now()),
            })
            first = "opened_logged" not in rec
            rec["opened_logged"] = True
            received[rid] = rec
            _write_json(self.received_path, received)
        if first:
            sender = f" from {rec['from']}" if rec["from"] else ""
            self._record("link_opened", f"Opened a shared link to {quoted(rec['name'])}{sender}", link_id=rid)
        for i, f in enumerate(bundle["files"][:MAX_LINK_FILES]):
            if f.get("thumbnail"):  # decoded and re-encoded, never kept as sent
                try:
                    self._thumbs().make(self._item_id(rid, i), io.BytesIO(base64.b64decode(f["thumbnail"])))
                except (ValueError, TypeError) as exc:
                    log.warning("Shared thumbnail not usable: %s", exc)
        return self._public_received(rid, rec)

    def list_received(self) -> list[dict]:
        out = [self._public_received(r, rec) for r, rec in self._received().items()]
        return sorted(out, key=lambda x: -x["opened_at"])

    def received(self, rid: str) -> dict:
        rec = self._received().get(rid)
        if rec is None:
            raise KeyError(rid)
        return self._public_received(rid, rec)

    def forget_received(self, rid: str) -> None:
        with self._lock:
            received = self._received()
            rec = received.pop(rid, None)
            if rec is None:
                raise KeyError(rid)
            _write_json(self.received_path, received)
        count = len(rec.get("files") or [None])
        for i in range(count):
            self.thumbnail_path(rid, i).unlink(missing_ok=True)
            self.library.chunk_cache.forget(f"link:{rid}:{i}" if i else "link:" + rid)

    def _manifest(self, rid: str, index: int = 0) -> tuple[Manifest, WebhookClient]:
        rec = self._received().get(rid)
        if rec is None:
            raise KeyError(rid)
        bundle, key, hook = self._fetch(rec["link"])
        return bundle_manifest(bundle, key, self.library.engine.keyring.primary, index), hook

    def reader(self, rid: str, index: int = 0) -> RangeReader:
        manifest, hook = self._manifest(rid, index)
        engine = self.library.engine
        return RangeReader(f"link:{rid}:{index}" if index else "link:" + rid, manifest, hook,
                           self.library.chunk_cache, retry=LINK_RETRY, keyring=engine.keyring)

    def save_all(self, rid: str, folder_id: str = "") -> dict:
        """*Add all to my SharD*: a folder named after the link (with the
        link's own subfolders) and one background upload per file."""
        rec = self._received().get(rid)
        if rec is None:
            raise KeyError(rid)
        files = rec.get("files") or []
        if len(files) <= 1:
            return {"jobs": [self.save_to_library(rid, folder_id)], "folder_id": folder_id}
        lib = self.library
        lib.check_upload_folder(folder_id)
        lib.check_disk_space(max(f["size"] for f in files))
        top = lib.create_folder(rec["name"], folder_id)["id"]
        made: dict[str, str] = {"": top}
        jobs = []
        for i, f in enumerate(files):
            parts = [p for p in str(f.get("path") or f["name"]).split("/") if p][:-1]
            if len(files) > 1 and parts and parts[0] == rec["name"]:
                parts = parts[1:]  # the link's own top folder is the new folder
            where = ""
            for part in parts:
                key = f"{where}/{part}"
                if key not in made:
                    made[key] = lib.create_folder(part, made[where])["id"]
                where = key
            jobs.append(self.save_to_library(rid, made[where], index=i, record=False))
        with self._lock:
            received = self._received()
            if rid in received:
                received[rid]["saved_folder_id"] = top
                _write_json(self.received_path, received)
        return {"jobs": jobs, "folder_id": top}

    def save_to_library(self, rid: str, folder_id: str = "", index: int = 0, record: bool = True) -> dict:
        """*Add to my SharD*: download and verify the whole file, then upload
        it through this user's own storage (a normal background upload)."""
        manifest, hook = self._manifest(rid, index)
        lib = self.library
        lib.check_upload_folder(folder_id)
        lib.check_disk_space(manifest.size_bytes)
        job_id, path = lib.transfers.new_upload_path()
        try:
            rec = self._received().get(rid) or {}
            peer = getattr(lib, "peer", None)
            source = peer.link_source(rid, index, rec.get("link", "")) if peer is not None else None
            reconstruct_file(manifest, hook, path, staging_dir=lib.engine.staging_root,
                             retry=LINK_RETRY, keyring=lib.engine.keyring, peer=source)
        except BaseException:
            path.unlink(missing_ok=True)
            raise
        from app.services.library import clean_filename

        job = lib.transfers.upload(job_id, path, clean_filename(manifest.original_filename),
                                   manifest.size_bytes, folder_id, origin="link")
        if self.thumbnail_path(rid, index).is_file():  # keeps a video's or PDF's preview
            lib.thumbs.make(job["file_id"], self.thumbnail_path(rid, index))
        if record:
            with self._lock:
                received = self._received()
                if rid in received:
                    received[rid]["saved_file_id"] = job["file_id"]
                    _write_json(self.received_path, received)
        return job
