"""Requests and answers over a peer connection.

Each message is ``header length (2) | body length (4) | JSON header | body``.
The client asks for one piece at a time:

    {"op": "piece", "want": {...}, "offset": n, "length": n, "sha256": "..."}

and gets ``{"ok": true}`` with the piece's bytes as the body, or
``{"ok": false, "error": "..."}``. ``want`` names the file the way the
connection's scope allows (a file id between your own PCs, or a share id and
file number for a share link). The serving PC reads the piece from its local
copy of the file and checks its SHA-256 before sending; the receiving PC
checks it again against its own manifest, so a changed or damaged local copy
can never end up in a download.
"""

from __future__ import annotations

import json
import logging
import struct
import threading
from collections.abc import Callable

from app.peer.transport import Connection, PeerError

log = logging.getLogger("shard.peer")

MAX_HEADER = 64 * 1024
MAX_BODY = 40 * 1024 * 1024
IDLE = 60.0  # a serving connection with no requests for this long is closed


def send_msg(conn: Connection, header: dict, body: bytes = b"") -> None:
    head = json.dumps(header, separators=(",", ":")).encode()
    conn.send(struct.pack(">HI", len(head), len(body)) + head + body)


def recv_msg(conn: Connection, timeout: float = 30.0) -> tuple[dict, bytes]:
    hlen, blen = struct.unpack(">HI", conn.recv_exact(6, timeout))
    if hlen > MAX_HEADER or blen > MAX_BODY:
        raise PeerError("Message too large")
    try:
        header = json.loads(conn.recv_exact(hlen, timeout))
    except ValueError:
        raise PeerError("Damaged message") from None
    if not isinstance(header, dict):
        raise PeerError("Damaged message")
    # big bodies take a while: allow ~1 MB/s at worst before giving up
    body = conn.recv_exact(blen, timeout + blen / 1_000_000) if blen else b""
    return header, body


def serve(conn: Connection, read_piece: Callable[[object, dict], bytes | None], name: str = "") -> None:
    """Answer requests until the other side goes quiet or disconnects.
    ``read_piece(ctx, request)`` returns the verified piece or None."""
    try:
        while True:
            try:
                req, _ = recv_msg(conn, timeout=IDLE)
            except PeerError:
                return
            op = req.get("op")
            if op == "hello":
                send_msg(conn, {"ok": True, "name": name})
            elif op == "piece":
                try:
                    data = read_piece(conn.ctx, req)
                except Exception as exc:
                    log.info("Peer piece request failed: %s", exc)
                    data = None
                if data is None:
                    send_msg(conn, {"ok": False, "error": "not here"})
                else:
                    send_msg(conn, {"ok": True}, data)
            elif op == "bye":
                return
            else:
                send_msg(conn, {"ok": False, "error": "unknown request"})
    except PeerError:
        pass
    finally:
        conn.close()


class PeerLink:
    """The client side of one connection. One request at a time; callers
    that find it busy use Discord for that piece instead of waiting."""

    def __init__(self, conn: Connection, name: str = "", scope: tuple = ()) -> None:
        self.conn = conn
        self.name = name
        self.scope = scope
        self._lock = threading.Lock()
        self.bytes = 0
        self.pieces = 0
        self.missing: set[str] = set()  # files the other PC said it doesn't have
        self.last_used = 0.0

    @property
    def alive(self) -> bool:
        return not self.conn.closed

    def try_acquire(self) -> bool:
        return self._lock.acquire(blocking=False)

    def release(self) -> None:
        self._lock.release()

    def request_piece(self, want: dict, offset: int, length: int, sha256: str) -> bytes | None:
        """Caller holds the link (``try_acquire``). None = the other PC doesn't have it."""
        send_msg(self.conn, {"op": "piece", "want": want, "offset": offset, "length": length, "sha256": sha256})
        header, body = recv_msg(self.conn, timeout=30.0)
        if not header.get("ok"):
            return None
        self.bytes += len(body)
        self.pieces += 1
        return body

    def close(self) -> None:
        try:
            if self._lock.acquire(timeout=1):
                try:
                    send_msg(self.conn, {"op": "bye"}, b"")
                finally:
                    self._lock.release()
        except PeerError:
            pass
        self.conn.close()
