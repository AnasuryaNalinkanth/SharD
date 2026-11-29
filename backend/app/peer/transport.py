"""UDP transport for peer links: hole punching and a reliable, encrypted stream.

One ``PeerSocket`` is one UDP socket (any free port). It carries:

- STUN requests and answers (to learn this PC's public address).
- ``PUNCH`` packets: sent by the serving PC to the other PC's addresses so
  its router lets that PC's packets in (UDP hole punching). They carry only
  the connection id.
- ``HELLO`` / ``REPLY``: the handshake (see ``crypto.Handshake``). The client
  sends HELLO to every address it was given (LAN and public); the first
  REPLY that proves the server knows the PSK wins.
- ``DATA``: everything else, AES-256-GCM sealed with the session keys, with
  the packet header as associated data and a per-direction counter as nonce.

Inside DATA, ``Connection`` runs a small reliable byte stream: numbered
segments, cumulative + selective ACKs, retransmission on timeout or when
later packets were acknowledged, and a TCP-like congestion window (slow
start, halve on loss). Both sides keep the path alive with pings and drop the
connection after ``IDLE_TIMEOUT`` seconds of silence.

Wrong keys, stray packets and replays of other sessions simply fail
authentication and are dropped without an answer.
"""

from __future__ import annotations

import logging
import socket
import threading
import time
from collections import OrderedDict, deque
from collections.abc import Callable
from dataclasses import dataclass, field

from cryptography.exceptions import InvalidTag
from cryptography.hazmat.primitives.ciphers.aead import AESGCM

from app.peer import stun
from app.peer.crypto import CONN_ID_BYTES, Handshake, nonce_for

log = logging.getLogger("shard.peer")

T_PUNCH = 0x81
T_HELLO = 0x90
T_REPLY = 0x91
T_DATA = 0xA0

K_SEG = 1
K_ACK = 2
K_PING = 3
K_PONG = 4
K_CLOSE = 5

HEAD = 1 + CONN_ID_BYTES  # type + connection id
DATA_HEAD = HEAD + 8  # + packet counter
MSS = 1150  # payload per segment: keeps packets under ~1200 bytes (no IP fragmentation)
MAX_ACK_RANGES = 8
RWND = 16_384  # segments the receiver keeps out of order
RBUF_MAX = 64 * 1024 * 1024
SEND_BUFFER = 4 * 1024 * 1024
MAX_CWND = 4096
MIN_RTO, MAX_RTO = 0.2, 3.0
IDLE_TIMEOUT = 30.0
KEEPALIVE = 5.0
TICK = 0.01


class PeerError(Exception):
    """The direct connection failed or broke; the caller uses Discord instead."""


@dataclass
class _Expect:
    psk: bytes
    on_connection: Callable[["Connection"], None]
    ctx: object
    expires: float
    replies: dict[bytes, bytes] = field(default_factory=dict)


@dataclass
class _Dial:
    hs: Handshake
    event: threading.Event = field(default_factory=threading.Event)
    conn: "Connection | None" = None


class PeerSocket:
    def __init__(self, host: str = "0.0.0.0", port: int = 0,
                 loss: Callable[[bytes, tuple], bool] | None = None) -> None:
        """``loss`` (tests only) returns True for an outgoing packet to drop."""
        self.sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.sock.bind((host, port))
        self.sock.settimeout(0.25)
        try:  # room for a full window of incoming packets
            self.sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 4 * 1024 * 1024)
            self.sock.setsockopt(socket.SOL_SOCKET, socket.SO_SNDBUF, 1024 * 1024)
        except OSError:
            pass
        self.port = self.sock.getsockname()[1]
        self.loss = loss
        self._lock = threading.Lock()
        self._conns: dict[bytes, Connection] = {}
        self._serving: dict[bytes, _Expect] = {}
        self._dialing: dict[bytes, _Dial] = {}
        self._stun: dict[bytes, list] = {}
        self._closed = threading.Event()
        self.last_used = time.monotonic()
        for target, name in ((self._recv_loop, "shard-peer-recv"), (self._tick_loop, "shard-peer-tick")):
            threading.Thread(target=target, name=name, daemon=True).start()

    # --- plumbing -----------------------------------------------------------

    def sendto(self, data: bytes, addr: tuple) -> None:
        if self.loss is not None and self.loss(data, addr):
            return
        try:
            self.sock.sendto(data, addr)
        except OSError:
            pass  # unreachable address: other candidates may work

    def _recv_loop(self) -> None:
        while not self._closed.is_set():
            try:
                data, addr = self.sock.recvfrom(65535)
            except socket.timeout:
                continue
            except ConnectionResetError:  # Windows reports ICMP "port unreachable" this way
                continue
            except OSError:
                if self._closed.is_set():
                    return
                continue
            try:
                self._dispatch(data, addr)
            except Exception as exc:  # one bad packet must never stop the socket
                log.debug("Dropped a peer packet: %s", exc)

    def _tick_loop(self) -> None:
        while not self._closed.wait(TICK):
            now = time.monotonic()
            with self._lock:
                conns = list(self._conns.values())
                for cid in [c for c, e in self._serving.items() if e.expires < now]:
                    del self._serving[cid]
            for conn in conns:
                conn.tick(now)

    def _dispatch(self, data: bytes, addr: tuple) -> None:
        if stun.is_stun(data):
            parsed = stun.parse_response(data)
            if parsed:
                waiter = self._stun.get(parsed[0])
                if waiter is not None:
                    waiter[1].append(parsed[1])
                    waiter[0].set()
            return
        if len(data) < HEAD:
            return
        kind, cid = data[0], data[1:HEAD]
        if kind == T_DATA:
            conn = self._conns.get(cid)
            if conn is not None:
                conn._on_datagram(data, addr)
        elif kind == T_HELLO:
            self._on_hello(cid, data[HEAD:], addr)
        elif kind == T_REPLY:
            self._on_reply(cid, data[HEAD:], addr)
        # T_PUNCH: its only job was to open the sender's router; nothing to do

    def _forget(self, conn: "Connection") -> None:
        with self._lock:
            if self._conns.get(conn.conn_id) is conn:
                del self._conns[conn.conn_id]
            self.last_used = time.monotonic()

    @property
    def busy(self) -> bool:
        with self._lock:
            return bool(self._conns or self._serving or self._dialing)

    def close(self) -> None:
        self._closed.set()
        with self._lock:
            conns = list(self._conns.values())
        for c in conns:
            c.close()
        try:
            self.sock.close()
        except OSError:
            pass

    # --- STUN -----------------------------------------------------------------

    def public_addresses(self, servers=stun.DEFAULT_SERVERS, timeout: float = 2.0) -> list[tuple[str, int]]:
        """This socket's address as seen from the internet (one per answering
        server; two different ports mean a router that maps every destination
        differently, where hole punching rarely works)."""
        waiter = [threading.Event(), []]
        txids = []
        for host, port in servers:
            try:
                ip = socket.getaddrinfo(host, port, socket.AF_INET, socket.SOCK_DGRAM)[0][4][0]
            except OSError:
                continue
            txid = stun.new_transaction()
            self._stun[txid] = waiter
            txids.append(txid)
            self.sendto(stun.request(txid), (ip, port))
        try:
            if txids and waiter[0].wait(timeout):
                time.sleep(0.2)  # let the other servers answer too
            out: list[tuple[str, int]] = []
            for a in waiter[1]:
                if a not in out:
                    out.append(a)
            return out
        finally:
            for t in txids:
                self._stun.pop(t, None)

    # --- serving side ---------------------------------------------------------

    def expect(self, conn_id: bytes, psk: bytes, on_connection: Callable[["Connection"], None],
               ctx: object = None, ttl: float = 30.0) -> None:
        """Accept one handshake for ``conn_id`` (from the signaling answer)
        within ``ttl`` seconds; ``on_connection`` runs in a new thread."""
        with self._lock:
            self._serving[conn_id] = _Expect(psk, on_connection, ctx, time.monotonic() + ttl)
            self.last_used = time.monotonic()

    def punch(self, conn_id: bytes, candidates: list[tuple[str, int]], duration: float = 12.0) -> None:
        """Send PUNCH to the other PC's addresses for a while, so its packets
        get through this PC's router (stops once the connection is up)."""
        packet = bytes([T_PUNCH]) + conn_id

        def run() -> None:
            end = time.monotonic() + duration
            while time.monotonic() < end and not self._closed.is_set():
                conn = self._conns.get(conn_id)
                if conn is not None and conn.confirmed:
                    return
                for c in candidates:
                    self.sendto(packet, c)
                time.sleep(0.2)

        threading.Thread(target=run, name="shard-peer-punch", daemon=True).start()

    def _on_hello(self, cid: bytes, body: bytes, addr: tuple) -> None:
        new = None
        with self._lock:
            exp = self._serving.get(cid)
            if exp is None:
                return
            reply = exp.replies.get(body)
            if reply is None:
                if cid in self._conns or exp.replies:
                    return  # one connection per id
                hs = Handshake(exp.psk, cid)
                try:
                    reply, k_send, k_recv = hs.reply(body)
                except ValueError:
                    return
                new = Connection(self, cid, addr, k_send, k_recv, ctx=exp.ctx, initiator=False)
                self._conns[cid] = new
                exp.replies[body] = reply
        self.sendto(bytes([T_REPLY]) + cid + reply, addr)  # resent for every copy of the hello
        if new is not None:
            threading.Thread(target=exp.on_connection, args=(new,), name="shard-peer-serve", daemon=True).start()

    # --- connecting side --------------------------------------------------------

    def connect(self, conn_id: bytes, psk: bytes, candidates: list[tuple[str, int]],
                timeout: float = 10.0) -> "Connection":
        """Handshake with whichever of ``candidates`` answers first."""
        if not candidates:
            raise PeerError("No address to try")
        dial = _Dial(Handshake(psk, conn_id))
        hello = bytes([T_HELLO]) + conn_id + dial.hs.hello()
        with self._lock:
            self._dialing[conn_id] = dial
            self.last_used = time.monotonic()
        try:
            end = time.monotonic() + timeout
            while True:
                for c in candidates:
                    self.sendto(hello, c)
                if dial.event.wait(0.25):
                    break
                if time.monotonic() > end or self._closed.is_set():
                    raise PeerError("The other PC didn't answer (blocked by a router or firewall)")
        finally:
            with self._lock:
                self._dialing.pop(conn_id, None)
        conn = dial.conn
        conn.ping()  # lets the server know the handshake finished
        return conn

    def _on_reply(self, cid: bytes, body: bytes, addr: tuple) -> None:
        dial = self._dialing.get(cid)
        if dial is None or dial.conn is not None:
            return
        try:
            k_send, k_recv = dial.hs.finish(body)
        except InvalidTag:
            return  # not the PC we're looking for
        with self._lock:
            if dial.conn is not None:
                return
            conn = Connection(self, cid, addr, k_send, k_recv, initiator=True)
            self._conns[cid] = conn
            dial.conn = conn
        dial.event.set()


class Connection:
    """A reliable, ordered, encrypted byte stream to one peer."""

    def __init__(self, node: PeerSocket, conn_id: bytes, addr: tuple, k_send: bytes, k_recv: bytes,
                 ctx: object = None, initiator: bool = False) -> None:
        self.node = node
        self.conn_id = conn_id
        self.addr = addr
        self.ctx = ctx
        self._seal = AESGCM(k_send)
        self._open = AESGCM(k_recv)
        self._ctr = 1
        self._cond = threading.Condition()
        now = time.monotonic()
        self.last_recv = self.last_send = now
        self.confirmed = initiator  # serving side: once a valid packet arrived
        self.closed = False
        self.error = ""
        # sending
        self._queue: deque[bytes] = deque()
        self._queued = 0
        self._next_seq = 0
        self._inflight: OrderedDict[int, list] = OrderedDict()  # seq -> [payload, sent_at, times sent]
        self.cwnd = 16.0
        self.ssthresh = float(MAX_CWND)
        self.srtt: float | None = None
        self._rttvar = 0.0
        self.rto = 0.5
        self._backoff = 0
        self._recover = -1
        # receiving
        self._rcv_next = 0
        self._ooo: dict[int, bytes] = {}
        self._rbuf = bytearray()
        self._unacked_rx = 0
        self._ack_due = 0.0
        self.retransmits = 0

    # --- packets ---------------------------------------------------------------

    def _raw(self, inner: bytes) -> None:
        ctr = self._ctr
        self._ctr += 1
        head = bytes([T_DATA]) + self.conn_id + ctr.to_bytes(8, "big")
        self.node.sendto(head + self._seal.encrypt(nonce_for(ctr), inner, head), self.addr)
        self.last_send = time.monotonic()

    def _on_datagram(self, data: bytes, addr: tuple) -> None:
        if len(data) < DATA_HEAD + 16:
            return
        head = data[:DATA_HEAD]
        ctr = int.from_bytes(data[HEAD:DATA_HEAD], "big")
        if ctr == 0:
            return
        try:
            inner = self._open.decrypt(nonce_for(ctr), data[DATA_HEAD:], head)
        except InvalidTag:
            return
        if not inner:
            return
        with self._cond:
            if self.closed:
                return
            self.addr = addr  # keep using whichever path works (routers may re-map)
            self.confirmed = True
            self.last_recv = time.monotonic()
            kind = inner[0]
            if kind == K_SEG and len(inner) > 5:
                self._on_seg(int.from_bytes(inner[1:5], "big"), inner[5:])
            elif kind == K_ACK:
                self._on_ack(inner[1:])
            elif kind == K_PING:
                self._raw(bytes([K_PONG]))
            elif kind == K_CLOSE:
                self._shutdown("The other PC closed the connection")

    # --- receiving ---------------------------------------------------------------

    def _on_seg(self, seq: int, payload: bytes) -> None:
        if seq < self._rcv_next:
            self._send_ack()  # a duplicate: our ACK was probably lost
            return
        if len(self._rbuf) > RBUF_MAX:
            return  # reader is behind; the sender will resend
        if seq == self._rcv_next:
            self._rbuf += payload
            self._rcv_next += 1
            while self._rcv_next in self._ooo:
                self._rbuf += self._ooo.pop(self._rcv_next)
                self._rcv_next += 1
            self._cond.notify_all()
            self._unacked_rx += 1
            if self._ooo or self._unacked_rx >= 8:
                self._send_ack()
            elif not self._ack_due:
                self._ack_due = time.monotonic() + TICK
        elif seq - self._rcv_next < RWND:
            self._ooo.setdefault(seq, payload)
            self._send_ack()

    def _send_ack(self) -> None:
        ranges: list[tuple[int, int]] = []
        if self._ooo:
            keys = sorted(self._ooo)
            start = prev = keys[0]
            for k in keys[1:]:
                if k != prev + 1:
                    ranges.append((start, prev + 1))
                    if len(ranges) >= MAX_ACK_RANGES:
                        break
                    start = k
                prev = k
            else:
                ranges.append((start, prev + 1))
        body = bytearray([K_ACK]) + self._rcv_next.to_bytes(4, "big") + bytes([len(ranges)])
        for s, e in ranges:
            body += s.to_bytes(4, "big") + e.to_bytes(4, "big")
        self._raw(bytes(body))
        self._unacked_rx = 0
        self._ack_due = 0.0

    def recv_exact(self, n: int, timeout: float = 30.0) -> bytes:
        end = time.monotonic() + timeout
        with self._cond:
            while len(self._rbuf) < n:
                if self.closed:
                    raise PeerError(self.error or "Connection closed")
                left = end - time.monotonic()
                if left <= 0:
                    raise PeerError("The other PC stopped sending")
                self._cond.wait(left)
            out = bytes(self._rbuf[:n])
            del self._rbuf[:n]
            return out

    # --- sending -------------------------------------------------------------------

    def _send_seg(self, seq: int, entry: list, now: float) -> None:
        self._raw(bytes([K_SEG]) + seq.to_bytes(4, "big") + entry[0])
        if entry[2]:
            self.retransmits += 1
        entry[1] = now
        entry[2] += 1

    def _pump(self) -> None:
        now = time.monotonic()
        while self._queue and len(self._inflight) < int(self.cwnd):
            payload = self._queue.popleft()
            self._queued -= len(payload)
            seq = self._next_seq
            self._next_seq += 1
            entry = [payload, now, 0]
            self._inflight[seq] = entry
            self._send_seg(seq, entry, now)
        self._cond.notify_all()

    def send(self, data: bytes, timeout: float = 60.0) -> None:
        view = memoryview(data)
        pos = 0
        end = time.monotonic() + timeout
        with self._cond:
            while pos < len(view):
                while self._queued >= SEND_BUFFER and not self.closed:
                    left = end - time.monotonic()
                    if left <= 0:
                        raise PeerError("The other PC stopped receiving")
                    self._cond.wait(left)
                if self.closed:
                    raise PeerError(self.error or "Connection closed")
                seg = bytes(view[pos:pos + MSS])
                self._queue.append(seg)
                self._queued += len(seg)
                pos += len(seg)
                if len(self._queue) >= 64:
                    self._pump()
            self._pump()

    def _rtt_sample(self, entry: list, now: float) -> None:
        if entry[2] != 1:  # Karn: no samples from resent packets
            return
        rtt = max(now - entry[1], 1e-4)
        if self.srtt is None:
            self.srtt, self._rttvar = rtt, rtt / 2
        else:
            self._rttvar = 0.75 * self._rttvar + 0.25 * abs(self.srtt - rtt)
            self.srtt = 0.875 * self.srtt + 0.125 * rtt
        self.rto = min(MAX_RTO, max(MIN_RTO, self.srtt + 4 * self._rttvar))

    def _on_ack(self, body: bytes) -> None:
        if len(body) < 5:
            return
        cum, n = int.from_bytes(body[:4], "big"), body[4]
        ranges = []
        for i in range(min(n, MAX_ACK_RANGES)):
            off = 5 + 8 * i
            if off + 8 > len(body):
                break
            ranges.append((int.from_bytes(body[off:off + 4], "big"), int.from_bytes(body[off + 4:off + 8], "big")))
        now = time.monotonic()
        acked = 0
        while self._inflight:
            seq = next(iter(self._inflight))
            if seq >= cum:
                break
            self._rtt_sample(self._inflight.popitem(last=False)[1], now)
            acked += 1
        highest = -1
        for s, e in ranges:
            if e - s > RWND:
                continue
            for seq in range(max(s, cum), e):
                entry = self._inflight.pop(seq, None)
                if entry is not None:
                    self._rtt_sample(entry, now)
                    acked += 1
            highest = max(highest, e - 1)
        if acked:
            self._backoff = 0
            if self.cwnd < self.ssthresh:
                self.cwnd += acked
            else:
                self.cwnd += acked / self.cwnd
            self.cwnd = min(self.cwnd, MAX_CWND)
        if highest >= 0:  # packets well below the highest acknowledged one were lost
            wait = max(self.srtt or 0.05, 0.02)
            lost_from = None
            for seq, entry in self._inflight.items():
                if seq >= highest - 2:
                    break
                if now - entry[1] > wait:
                    lost_from = seq if lost_from is None else lost_from
                    self._send_seg(seq, entry, now)
            if lost_from is not None and lost_from > self._recover:
                self.ssthresh = max(self.cwnd / 2, 8.0)
                self.cwnd = self.ssthresh
                self._recover = self._next_seq
        self._pump()

    # --- timers ----------------------------------------------------------------------

    def tick(self, now: float) -> None:
        with self._cond:
            if self.closed:
                return
            if now - self.last_recv > IDLE_TIMEOUT:
                self._shutdown("The other PC stopped answering")
                return
            if self._ack_due and now >= self._ack_due:
                self._send_ack()
            if self._inflight:
                seq, entry = next(iter(self._inflight.items()))
                if now - entry[1] > self.rto * (2 ** min(self._backoff, 4)):
                    self.ssthresh = max(self.cwnd / 2, 8.0)
                    self.cwnd = 4.0
                    self._backoff += 1
                    self._recover = self._next_seq
                    for i, (s, e) in enumerate(self._inflight.items()):
                        if i >= 32:
                            break
                        self._send_seg(s, e, now)
            elif not self._queue and now - self.last_send > KEEPALIVE:
                self._raw(bytes([K_PING]))

    def ping(self) -> None:
        with self._cond:
            if not self.closed:
                self._raw(bytes([K_PING]))

    def _shutdown(self, why: str) -> None:
        if self.closed:
            return
        self.closed = True
        self.error = why
        self._cond.notify_all()
        self.node._forget(self)

    def close(self) -> None:
        with self._cond:
            if self.closed:
                return
            self._raw(bytes([K_CLOSE]))
            self._shutdown("Connection closed")
