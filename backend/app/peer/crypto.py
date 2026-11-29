"""Keys for peer links.

Who may connect is decided by a pre-shared key (PSK) that only the right
PCs can know:

- Between your own PCs: derived from your master key (the one your recovery
  key restores), so any PC signed in with your recovery key qualifies and
  nobody else, Discord included, does.
- For a share link: derived from that link's key, so whoever holds the link
  (and only that link) can fetch that link's files from the sharer's PC.

The handshake is ephemeral X25519 with the PSK mixed into HKDF (in the
spirit of Noise ``NNpsk``): both sides get fresh session keys every time
(forward secrecy), and someone without the PSK can neither read the session
nor pass the server's key confirmation. Everything after the handshake is
AES-256-GCM with a per-direction key and a packet counter as nonce.

Signaling messages (addresses, connection ids) are sealed with a key derived
from the same PSK before they are posted to Discord, so Discord only ever
sees ciphertext.
"""

from __future__ import annotations

import base64
import json
import os

from cryptography.exceptions import InvalidTag
from cryptography.hazmat.primitives import hashes
from cryptography.hazmat.primitives.asymmetric.x25519 import X25519PrivateKey, X25519PublicKey
from cryptography.hazmat.primitives.ciphers.aead import AESGCM
from cryptography.hazmat.primitives.kdf.hkdf import HKDF
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat

KEY_BYTES = 32
CONN_ID_BYTES = 8
RANDOM_BYTES = 16
PUB_BYTES = 32
TAG_BYTES = 16
SIGNAL_AAD = b"shard:peer:signal:v1"


class BadSignal(ValueError):
    """A signaling message that isn't ours (wrong key, damaged, or not SharD)."""


def hkdf(ikm: bytes, info: bytes, salt: bytes | None = None, length: int = KEY_BYTES) -> bytes:
    return HKDF(algorithm=hashes.SHA256(), length=length, salt=salt, info=info).derive(ikm)


def own_psk(master) -> bytes:
    """The PSK shared by every PC holding this master key."""
    return master.derive(b"shard:peer:own:v1")


def link_psk(link_key: bytes, share_id: str) -> bytes:
    """The PSK for one share link (the owner keeps only this, not the link key)."""
    return hkdf(link_key, b"shard:peer:link:v1|" + share_id.encode())


def signal_key(psk: bytes) -> bytes:
    return hkdf(psk, b"shard:peer:signal-key:v1")


def seal_signal(psk: bytes, obj: dict) -> str:
    nonce = os.urandom(12)
    ct = AESGCM(signal_key(psk)).encrypt(nonce, json.dumps(obj, separators=(",", ":")).encode(), SIGNAL_AAD)
    return base64.b64encode(nonce + ct).decode()


def open_signal(psk: bytes, text: str) -> dict:
    try:
        raw = base64.b64decode(text, validate=True)
        data = AESGCM(signal_key(psk)).decrypt(raw[:12], raw[12:], SIGNAL_AAD)
        obj = json.loads(data)
    except (InvalidTag, ValueError, TypeError):
        raise BadSignal("not a SharD signal for this key") from None
    if not isinstance(obj, dict):
        raise BadSignal("damaged signal")
    return obj


# --- handshake --------------------------------------------------------------------


def _pub(key: X25519PrivateKey) -> bytes:
    return key.public_key().public_bytes(Encoding.Raw, PublicFormat.Raw)


def nonce_for(counter: int) -> bytes:
    return b"\0\0\0\0" + counter.to_bytes(8, "big")


class Handshake:
    """One side's half of the handshake. ``hello`` is what the client sends;
    the server answers with ``reply``; the client checks it with ``finish``."""

    def __init__(self, psk: bytes, conn_id: bytes) -> None:
        if len(psk) != KEY_BYTES or len(conn_id) != CONN_ID_BYTES:
            raise ValueError("bad psk or connection id")
        self.psk = psk
        self.conn_id = conn_id
        self._eph = X25519PrivateKey.generate()
        self.pub = _pub(self._eph)
        self.rand = os.urandom(RANDOM_BYTES)

    def _keys(self, peer_pub: bytes, transcript: bytes) -> tuple[bytes, bytes]:
        shared = self._eph.exchange(X25519PublicKey.from_public_bytes(peer_pub))
        okm = hkdf(shared, b"shard:peer:session:v1|" + transcript, salt=self.psk, length=2 * KEY_BYTES)
        return okm[:KEY_BYTES], okm[KEY_BYTES:]  # client->server, server->client

    def hello(self) -> bytes:
        return self.pub + self.rand

    def reply(self, hello: bytes) -> tuple[bytes, bytes, bytes]:
        """Server side. Returns ``(reply, send_key, recv_key)``."""
        if len(hello) != PUB_BYTES + RANDOM_BYTES:
            raise ValueError("bad hello")
        c_pub, c_rand = hello[:PUB_BYTES], hello[PUB_BYTES:]
        transcript = self.conn_id + c_pub + self.pub + c_rand + self.rand
        c2s, s2c = self._keys(c_pub, transcript)
        confirm = AESGCM(s2c).encrypt(nonce_for(0), b"", transcript)
        return self.pub + self.rand + confirm, s2c, c2s

    def finish(self, reply: bytes) -> tuple[bytes, bytes]:
        """Client side. Returns ``(send_key, recv_key)`` or raises InvalidTag
        when the server doesn't know the PSK."""
        if len(reply) != PUB_BYTES + RANDOM_BYTES + TAG_BYTES:
            raise InvalidTag()
        s_pub, s_rand, confirm = reply[:PUB_BYTES], reply[PUB_BYTES:PUB_BYTES + RANDOM_BYTES], reply[-TAG_BYTES:]
        transcript = self.conn_id + self.pub + s_pub + self.rand + s_rand
        c2s, s2c = self._keys(s_pub, transcript)
        AESGCM(s2c).decrypt(nonce_for(0), confirm, transcript)
        return c2s, s2c
