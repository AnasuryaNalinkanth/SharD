"""Minimal STUN (RFC 5389) Binding client: "what address does the internet see?"

Only the Binding request is used, against free public STUN servers. The
request carries nothing but a random transaction id; the answer is this PC's
public IPv4 address and port as seen from outside its router (NAT), which the
other PC needs for UDP hole punching. No TURN or relay is ever used.
"""

from __future__ import annotations

import os
import socket
import struct

MAGIC = 0x2112A442
BINDING_REQUEST = 0x0001
BINDING_SUCCESS = 0x0101
ATTR_MAPPED = 0x0001
ATTR_XOR_MAPPED = 0x0020

# Free public STUN servers (no account, no cost). Tried all at once; the first answer wins.
DEFAULT_SERVERS = (
    ("stun.l.google.com", 19302),
    ("stun1.l.google.com", 19302),
    ("stun.cloudflare.com", 3478),
)


def new_transaction() -> bytes:
    return os.urandom(12)


def request(txid: bytes) -> bytes:
    return struct.pack(">HHI", BINDING_REQUEST, 0, MAGIC) + txid


def is_stun(data: bytes) -> bool:
    return len(data) >= 20 and data[0] < 2 and struct.unpack(">I", data[4:8])[0] == MAGIC


def parse_response(data: bytes) -> tuple[bytes, tuple[str, int]] | None:
    """``(transaction id, (ip, port))`` from a Binding success, else None."""
    if not is_stun(data):
        return None
    mtype, length = struct.unpack(">HH", data[:4])
    if mtype != BINDING_SUCCESS or 20 + length > len(data):
        return None
    txid = data[8:20]
    pos, end = 20, 20 + length
    found = None
    while pos + 4 <= end:
        atype, alen = struct.unpack(">HH", data[pos:pos + 4])
        value = data[pos + 4:pos + 4 + alen]
        pos += 4 + alen + (-alen % 4)  # attributes are padded to 4 bytes
        if len(value) < 8 or value[1] != 0x01:  # IPv4 only
            continue
        port = struct.unpack(">H", value[2:4])[0]
        ip = value[4:8]
        if atype == ATTR_XOR_MAPPED:
            port ^= MAGIC >> 16
            ip = bytes(b ^ m for b, m in zip(ip, struct.pack(">I", MAGIC)))
            return txid, (socket.inet_ntoa(ip), port)
        if atype == ATTR_MAPPED and found is None:
            found = (socket.inet_ntoa(ip), port)
    return (txid, found) if found else None


def success(txid: bytes, addr: tuple[str, int]) -> bytes:
    """A Binding success answer (for tests and a local fake server)."""
    port = addr[1] ^ (MAGIC >> 16)
    ip = bytes(b ^ m for b, m in zip(socket.inet_aton(addr[0]), struct.pack(">I", MAGIC)))
    attr = struct.pack(">HH", ATTR_XOR_MAPPED, 8) + b"\x00\x01" + struct.pack(">H", port) + ip
    return struct.pack(">HHI", BINDING_SUCCESS, len(attr), MAGIC) + txid + attr
