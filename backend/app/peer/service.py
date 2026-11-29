"""Direct transfers for one user's library.

What this PC can serve ("seeds"): files it has a verified local copy of,
either in a synced folder (folder sync knows the path, size and modification
time) or a file it downloaded with SharD (recorded when the download
finished). A copy that changed since (different size or modification time)
is no longer served, and every piece is checked against the manifest's
SHA-256 before it is sent and again when it arrives.

Fetching: while a download runs, ``PeerSource.fetch`` is asked first for
each piece. The first time, it starts finding a peer in the background
(post an offer, wait for an answer, punch, handshake) and returns None, so
the download carries on from Discord meanwhile. Once a peer link is up,
pieces come from it whenever it is free; Discord keeps fetching the others
in parallel. Any error, timeout or bad piece just drops the link and that
piece comes from Discord. Nothing about a download depends on a peer.

Serving: ``start`` runs a light loop that every ``poll_every`` seconds asks
Discord for the server's channel list (one request) and only reads notes in
a channel whose last message changed: ``#shard-peers`` for your own PCs,
and the private channel of each share link this user made. An offer this PC
can serve gets an answer and a short burst of punch packets. The UDP socket
only exists while a transfer is being set up or running.
"""

from __future__ import annotations

import base64
import hashlib
import ipaddress
import json
import logging
import os
import socket
import threading
import time
from collections import deque
from pathlib import Path

from app.peer import protocol, stun
from app.peer.crypto import BadSignal, link_psk, open_signal, own_psk, seal_signal
from app.peer.protocol import PeerLink
from app.peer.signaling import (
    BotSignals, HookRendezvous, OwnRendezvous, answered_content, offer_content, split_content,
    wait_for_answer,
)
from app.peer.transport import PeerError, PeerSocket
from app.storage.base import StorageError

log = logging.getLogger("shard.peer")

POLL_EVERY = 15.0
ANSWER_WAIT = 25.0  # how long the downloading PC waits for another PC to answer
RETRY_AFTER = 300.0  # after a failed attempt, don't ask again for this file for a while
OFFER_MAX_AGE = 90.0
LINK_IDLE = 60.0
NODE_IDLE = 120.0
MAX_SERVING = 8
MAX_PIECE = 32 * 1024 * 1024
MAX_CANDIDATES = 8


def _read_json(path: Path) -> dict:
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
        return data if isinstance(data, dict) else {}
    except (FileNotFoundError, ValueError):
        return {}


def _write_json(path: Path, data: dict) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(".tmp")
    tmp.write_text(json.dumps(data), encoding="utf-8")
    os.replace(tmp, path)


def local_ipv4s() -> list[str]:
    """This PC's LAN addresses (no loopback, no link-local)."""
    ips: list[str] = []
    try:
        for info in socket.getaddrinfo(socket.gethostname(), None, socket.AF_INET):
            ips.append(info[4][0])
    except OSError:
        pass
    try:  # the address of the interface with the default route (sends nothing)
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        try:
            s.connect(("8.8.8.8", 80))
            ips.insert(0, s.getsockname()[0])
        finally:
            s.close()
    except OSError:
        pass
    out = []
    for ip in ips:
        if ip.startswith(("127.", "169.254.", "0.")) or ip in out:
            continue
        out.append(ip)
    return out


def clean_candidates(raw) -> list[tuple[str, int]]:
    """Addresses from a signal, checked: IPv4, a real port, at most a few."""
    out: list[tuple[str, int]] = []
    if not isinstance(raw, list):
        return out
    for c in raw[:MAX_CANDIDATES]:
        try:
            ip, port = str(c[0]), int(c[1])
            ipaddress.IPv4Address(ip)
        except (TypeError, ValueError, IndexError):
            continue
        if 0 < port < 65536 and (ip, port) not in out:
            out.append((ip, port))
    return out


class Seeds:
    """Local copies this PC can serve pieces from."""

    def __init__(self, path: Path, library) -> None:
        self.path = path
        self.library = library
        self._lock = threading.Lock()
        self._sync_cache: tuple[float, dict] = (0.0, {})

    def add(self, file_id: str, local: Path) -> None:
        try:
            st = Path(local).stat()
        except OSError:
            return
        with self._lock:
            data = _read_json(self.path)
            data[file_id] = {"path": str(local), "size": st.st_size, "mtime_ns": st.st_mtime_ns}
            if len(data) > 20_000:  # keep the newest
                data = dict(list(data.items())[-10_000:])
            _write_json(self.path, data)

    def _synced(self) -> dict:
        at, cache = self._sync_cache
        if time.monotonic() - at < 30:
            return cache
        sync = getattr(self.library, "sync", None)
        cache = sync.local_copies() if sync is not None and hasattr(sync, "local_copies") else {}
        self._sync_cache = (time.monotonic(), cache)
        return cache

    def path_for(self, file_id: str) -> Path | None:
        """A local copy of ``file_id`` that is still as it was, or None."""
        try:
            size = self.library.engine.store.load(file_id).size_bytes
        except Exception:
            return None
        candidates = []
        rec = _read_json(self.path).get(file_id)
        if isinstance(rec, dict):
            candidates.append((rec.get("path"), rec.get("size"), rec.get("mtime_ns")))
        synced = self._synced().get(file_id)
        if synced:
            candidates.append(synced)
        for p, want_size, mtime in candidates:
            try:
                st = Path(p).stat()
            except (OSError, TypeError):
                continue
            if st.st_size == size == want_size and st.st_mtime_ns == mtime:
                return Path(p)
        return None


class PeerSource:
    """Asked for each piece of one download; None means "use Discord"."""

    def __init__(self, service: "PeerService", scope: tuple, want: dict, connector) -> None:
        self.service = service
        self.scope = scope
        self.want = want
        self.want_key = json.dumps(want, sort_keys=True)
        self.connector = connector
        self.bytes = 0
        self.pieces = 0
        self.peer_name = ""

    def fetch(self, chunk) -> bytes | None:
        link = self.service._link_for(self.scope, self.want_key, self.connector)
        if link is None or self.want_key in link.missing or not link.try_acquire():
            return None
        try:
            data = link.request_piece(self.want, chunk.offset, chunk.length, chunk.sha256)
        except (PeerError, OSError, ValueError) as exc:
            log.info("Direct transfer from %s stopped: %s", link.name or "peer", exc)
            self.service._drop(link)
            return None
        finally:
            link.release()
        link.last_used = time.monotonic()
        if data is None:
            link.missing.add(self.want_key)
            return None
        if len(data) != chunk.length or hashlib.sha256(data).hexdigest() != chunk.sha256:
            log.warning("A piece from %s didn't match; using Discord", link.name or "peer")
            self.service._drop(link)
            return None
        self.bytes += len(data)
        self.pieces += 1
        self.peer_name = link.name
        self.service._count("in", len(data), link.name)
        return data


class PeerService:
    def __init__(self, library, root: Path | str) -> None:
        self.library = library
        self.root = Path(root)
        self.path = self.root / "peer.json"
        self.seeds = Seeds(self.root / "peer_seeds.json", library)
        self.host = "0.0.0.0"
        self.stun_servers = stun.DEFAULT_SERVERS
        self.poll_every = POLL_EVERY
        self.answer_wait = ANSWER_WAIT
        self.poll_answer_every = 1.5
        self.now = time.time
        self.bot_factory = self._default_bot
        from app.storage.discord_links import WebhookClient

        self.hook_factory = WebhookClient
        self.device_name = (socket.gethostname() or "PC")[:60]
        self._lock = threading.Lock()
        self._node: PeerSocket | None = None
        self._node_public: tuple[float, list] = (0.0, [])
        self._links: dict[tuple, PeerLink] = {}
        self._connecting: set[tuple] = set()
        self._failed: dict[tuple, float] = {}
        self._handled: deque[str] = deque(maxlen=500)
        self._seen: dict[str, int] = {}
        self._bot_cache: tuple[tuple, BotSignals] | None = None
        self._stop = threading.Event()
        self._thread: threading.Thread | None = None
        self.stats = {"received_bytes": 0, "sent_bytes": 0, "last_peer": "", "last_at": None}
        self.last_error = ""
        data = _read_json(self.path)
        if not isinstance(data.get("device_id"), str) or len(data["device_id"]) != 32:
            data = {"device_id": os.urandom(16).hex(), "own": True, "links": True}
            try:
                _write_json(self.path, data)
            except OSError:
                pass
        self._data = data

    # --- settings ---------------------------------------------------------------

    @property
    def device_id(self) -> str:
        return self._data["device_id"]

    @property
    def own_enabled(self) -> bool:
        return bool(self._data.get("own", True))

    @property
    def links_enabled(self) -> bool:
        return bool(self._data.get("links", True))

    def configure(self, own: bool | None = None, links: bool | None = None) -> dict:
        with self._lock:
            if own is not None:
                self._data["own"] = bool(own)
            if links is not None:
                self._data["links"] = bool(links)
            _write_json(self.path, self._data)
        if not self.own_enabled and not self.links_enabled:
            self._close_all()
        return self.status()

    def status(self) -> dict:
        with self._lock:
            active = [{"name": l.name, "kind": l.scope[0], "bytes": l.bytes, "pieces": l.pieces}
                      for l in self._links.values() if l.alive]
        return {
            "own": self.own_enabled, "links": self.links_enabled, "device_name": self.device_name,
            "available": self._bot() is not None, "active": active, **self.stats,
            "last_error": self.last_error,
        }

    def _count(self, direction: str, n: int, peer: str) -> None:
        with self._lock:
            self.stats["received_bytes" if direction == "in" else "sent_bytes"] += n
            if peer:
                self.stats["last_peer"] = peer
            self.stats["last_at"] = self.now()

    # --- Discord -----------------------------------------------------------------

    def _default_bot(self) -> BotSignals | None:
        from app.core.user_config import UserConfig

        cfg = UserConfig.load(self.root / "config.json")
        if cfg.storage_provider != "discord" or not (cfg.discord_bot_token and cfg.discord_guild_id):
            return None
        key = (cfg.discord_bot_token, cfg.discord_guild_id)
        if self._bot_cache and self._bot_cache[0] == key:
            return self._bot_cache[1]
        try:
            bot = BotSignals(cfg.discord_bot_token, cfg.discord_guild_id)
        except ValueError:
            return None
        self._bot_cache = (key, bot)
        return bot

    def _bot(self) -> BotSignals | None:
        try:
            return self.bot_factory()
        except Exception:
            return None

    # --- the UDP socket ------------------------------------------------------------

    def _ensure_node(self) -> PeerSocket:
        with self._lock:
            if self._node is None:
                self._node = PeerSocket(self.host)
                self._node_public = (0.0, [])
            return self._node

    def _candidates(self, node: PeerSocket) -> list[list]:
        ips = [self.host] if self.host not in ("0.0.0.0", "") else local_ipv4s()
        out = [[ip, node.port] for ip in ips]
        at, public = self._node_public
        if time.monotonic() - at > 60:
            try:
                public = node.public_addresses(self.stun_servers) if self.stun_servers else []
            except OSError:
                public = []
            self._node_public = (time.monotonic(), public)
        for ip, port in public:
            if [ip, port] not in out:
                out.append([ip, port])
        return out[:MAX_CANDIDATES]

    def reap(self) -> None:
        """Close links nobody used for a while, and the socket once idle."""
        now = time.monotonic()
        with self._lock:
            stale = [k for k, l in self._links.items()
                     if not l.alive or now - getattr(l, "last_used", now) > LINK_IDLE]
            links = [self._links.pop(k) for k in stale]
            node = self._node
            idle = (node is not None and not self._links and not self._connecting
                    and not node.busy and now - node.last_used > NODE_IDLE)
            if idle:
                self._node = None
        for l in links:
            l.close()
        if idle:
            node.close()

    def _close_all(self) -> None:
        with self._lock:
            links = list(self._links.values())
            self._links.clear()
            node, self._node = self._node, None
        for l in links:
            l.close()
        if node is not None:
            node.close()

    # --- downloading side ------------------------------------------------------------

    def own_source(self, file_id: str, manifest) -> PeerSource | None:
        """For a download of one of this user's files stored on Discord."""
        if not self.own_enabled or getattr(manifest, "provider", "") != "discord":
            return None
        if self.library.engine.keyring is None or self._bot() is None:
            return None
        return PeerSource(self, ("own",), {"file": file_id}, self._connect_own)

    def link_source(self, rid: str, index: int, link: str) -> PeerSource | None:
        """For a file from a share link someone sent this user."""
        if not self.links_enabled:
            return None
        from app.services.sharing import parse_link

        try:
            hook_id, token, _bundle, key = parse_link(link)
        except Exception:
            return None
        psk = link_psk(key, rid)

        def connect(want: dict, scope: tuple) -> PeerLink:
            return self._connect(HookRendezvous(self.hook_factory(hook_id, token)), psk, want, scope)

        return PeerSource(self, ("link", rid), {"share": rid, "index": index}, connect)

    def _connect_own(self, want: dict, scope: tuple) -> PeerLink:
        bot = self._bot()
        if bot is None:
            raise PeerError("Discord isn't connected")
        return self._connect(OwnRendezvous(bot), own_psk(self.library.engine.keyring.primary), want, scope)

    def _link_for(self, scope: tuple, want_key: str, connector) -> PeerLink | None:
        """A live link for ``scope``, or None (and maybe start finding one)."""
        now = time.monotonic()
        with self._lock:
            link = self._links.get(scope)
            if link is not None and link.alive:
                return link
            self._links.pop(scope, None)
            fail_key = (scope, want_key)
            if scope in self._connecting or now - self._failed.get(fail_key, -1e9) < RETRY_AFTER:
                return None
            if self._stop.is_set():
                return None
            self._connecting.add(scope)
        want = json.loads(want_key)

        def run() -> None:
            try:
                link = connector(want, scope)
                link.last_used = time.monotonic()
                with self._lock:
                    self._links[scope] = link
                    self._failed.pop(fail_key, None)
                log.info("Direct transfer link up with %s", link.name or "peer")
            except Exception as exc:  # any failure: Discord carries on alone
                with self._lock:
                    self._failed[fail_key] = time.monotonic()
                self.last_error = str(exc)
                log.info("No direct transfer: %s", exc)
            finally:
                with self._lock:
                    self._connecting.discard(scope)

        threading.Thread(target=run, name="shard-peer-connect", daemon=True).start()
        return None

    def _drop(self, link: PeerLink) -> None:
        with self._lock:
            if self._links.get(link.scope) is link:
                del self._links[link.scope]
        link.conn.close()

    def _connect(self, rv, psk: bytes, want: dict, scope: tuple) -> PeerLink:
        node = self._ensure_node()
        conn_id = os.urandom(8)
        offer = {"t": "offer", "v": 1, "dev": self.device_id, "name": self.device_name,
                 "conn": conn_id.hex(), "cands": self._candidates(node), "want": want, "ts": self.now()}
        mid = rv.post(offer_content(seal_signal(psk, offer)))
        try:
            sealed = wait_for_answer(rv, mid, self.answer_wait, every=self.poll_answer_every,
                                     stop=self._stop.is_set)
            if not sealed:
                raise PeerError("None of your other PCs answered (off, or don't have this file)")
            try:
                answer = open_signal(psk, sealed)
            except BadSignal:
                raise PeerError("The answer wasn't sealed with the right key") from None
            cands = clean_candidates(answer.get("cands"))
            conn = node.connect(conn_id, psk, cands, timeout=10.0)
            return PeerLink(conn, name=str(answer.get("name") or "")[:60], scope=scope)
        finally:
            try:
                rv.remove(mid)
            except Exception as exc:
                log.info("Could not delete a direct-transfer note: %s", exc)

    # --- serving side -------------------------------------------------------------------

    def start(self) -> None:
        if self._thread is not None:
            return
        self._thread = threading.Thread(target=self._loop, name="shard-peer-listen", daemon=True)
        self._thread.start()

    def stop(self) -> None:
        self._stop.set()
        self._close_all()

    def _loop(self) -> None:
        while not self._stop.wait(self.poll_every):
            try:
                self.poll_once()
            except Exception as exc:
                log.info("Direct transfer check failed: %s", exc)
            try:
                self.reap()
            except Exception:
                pass

    def _own_psks(self) -> list[bytes]:
        kr = self.library.engine.keyring
        return [own_psk(k) for k in kr.all()] if kr is not None else []

    def _share_psk(self, sid: str, rec: dict) -> bytes | None:
        try:
            if rec.get("peer_key"):
                return base64.b64decode(rec["peer_key"])
            if rec.get("key"):
                return link_psk(base64.b64decode(rec["key"]), sid)
        except (ValueError, TypeError):
            pass
        return None

    def poll_once(self) -> int:
        """Answer new offers this PC can serve. Returns how many it answered."""
        if not (self.own_enabled or self.links_enabled):
            return 0
        bot = self._bot()
        if bot is None:
            return 0
        chans = bot.channels()
        by_id = {str(c.get("id")): c for c in chans}
        boards = []
        if self.own_enabled:
            ch = bot.peer_channel(channels=chans)
            if ch and ch in by_id:
                boards.append((ch, self._own_psks(), ("own",), None))
        if self.links_enabled:
            shares = self.library.sharing._shares()
            for sid, rec in shares.items():
                if sid.startswith("_") or not isinstance(rec, dict):
                    continue
                psk = self._share_psk(sid, rec)
                ch = str(rec.get("channel_id") or "")
                if psk and ch in by_id and float(rec.get("expires_at") or 0) > self.now():
                    boards.append((ch, [psk], ("link", sid), rec))
        answered = 0
        for ch, psks, ctx, rec in boards:
            last = int(by_id[ch].get("last_message_id") or 0)
            after = self._seen.get(ch)  # None the first time: look at the newest few
            if after is not None and last <= after:
                continue
            msgs = bot.messages_after(ch, after, limit=50 if after is not None else 20)
            self._seen[ch] = max([int(m["id"]) for m in msgs] + [after or 0, last])
            for m in msgs:
                try:
                    answered += self._consider(bot, ch, m, psks, ctx, rec)
                except (StorageError, PeerError, OSError, ValueError) as exc:
                    log.info("Could not answer a direct-transfer offer: %s", exc)
        return answered

    def _consider(self, bot, channel: str, msg: dict, psks: list[bytes], ctx: tuple, rec: dict | None) -> int:
        parts = split_content(msg.get("content"))
        mid = str(msg.get("id"))
        if not parts or parts[1] or mid in self._handled:
            return 0
        for psk in psks:
            try:
                offer = open_signal(psk, parts[0])
                break
            except BadSignal:
                continue
        else:
            return 0
        self._handled.append(mid)
        if offer.get("t") != "offer" or offer.get("dev") == self.device_id:
            return 0
        try:
            if abs(self.now() - float(offer.get("ts"))) > OFFER_MAX_AGE:
                return 0
            conn_id = bytes.fromhex(str(offer.get("conn")))
        except (TypeError, ValueError):
            return 0
        if len(conn_id) != 8 or not self._file_for(ctx, offer.get("want")):
            return 0
        node = self._ensure_node()
        with node._lock:
            if len(node._conns) >= MAX_SERVING:
                return 0
        node.expect(conn_id, psk, self._serve, ctx=ctx, ttl=30.0)
        answer = {"t": "answer", "v": 1, "dev": self.device_id, "name": self.device_name,
                  "cands": self._candidates(node), "ts": self.now()}
        content = answered_content(msg["content"], seal_signal(psk, answer))
        if ctx[0] == "own":
            bot.edit(channel, mid, content)
        else:
            hook = self.hook_factory(rec["webhook_id"], rec["webhook_token"])
            hook.edit_text(mid, content)
        node.punch(conn_id, clean_candidates(offer.get("cands")))
        return 1

    def _file_for(self, ctx: tuple, want) -> str | None:
        """The file id ``want`` names, if this connection may ask for it."""
        if not isinstance(want, dict):
            return None
        if ctx[0] == "own":
            fid = want.get("file")
        elif ctx[0] == "link":
            if want.get("share") != ctx[1]:
                return None
            rec = self.library.sharing._shares().get(ctx[1]) or {}
            try:
                idx = int(want.get("index"))
                fid = (rec.get("file_ids") or [rec.get("file_id")])[idx] if idx >= 0 else None
            except (TypeError, ValueError, IndexError):
                return None
        else:
            return None
        if not isinstance(fid, str) or self.seeds.path_for(fid) is None:
            return None
        return fid

    def _serve(self, conn) -> None:
        protocol.serve(conn, self._read_piece, name=self.device_name)

    def _read_piece(self, ctx, req: dict) -> bytes | None:
        fid = self._file_for(ctx, req.get("want"))
        if fid is None:
            return None
        try:
            offset, length, sha = int(req["offset"]), int(req["length"]), str(req["sha256"])
        except (KeyError, TypeError, ValueError):
            return None
        if offset < 0 or not 0 < length <= MAX_PIECE:
            return None
        path = self.seeds.path_for(fid)
        if path is None:
            return None
        with open(path, "rb") as f:
            f.seek(offset)
            data = f.read(length)
        if len(data) != length or hashlib.sha256(data).hexdigest() != sha:
            return None
        self._count("out", len(data), "")
        return data
