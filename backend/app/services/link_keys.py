"""How a share link carries its key (the part after ``#``, which SharD never
sends anywhere).

- Plain: the 256-bit link key itself, 43 base64url characters.
- Password (``p.``): the link key encrypted with a key made from a password
  (scrypt, then AES-256-GCM). The link alone is not enough; the password is
  sent another way. Wrong passwords are only checked on the recipient's PC,
  so a weak password can be guessed offline by someone who has the link:
  the app asks for at least 8 characters.
- Person (``r.``): the link key sealed to one SharD user's public key
  (X25519, then HKDF-SHA256, then AES-256-GCM). Only that person's SharD can
  open it, even if the link is forwarded or leaks.

A user's SharD ID (X25519 key pair) is derived from their master key, so the
recovery key brings it back on a new PC and nothing extra has to be stored or
backed up. Opening tries every master key on this PC.
"""

from __future__ import annotations

import base64
import os
import re

from cryptography.exceptions import InvalidTag
from cryptography.hazmat.primitives import hashes
from cryptography.hazmat.primitives.asymmetric.x25519 import X25519PrivateKey, X25519PublicKey
from cryptography.hazmat.primitives.ciphers.aead import AESGCM
from cryptography.hazmat.primitives.kdf.hkdf import HKDF
from cryptography.hazmat.primitives.kdf.scrypt import Scrypt
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat

KEY_BYTES = 32
NONCE = 12
SALT = 16
MIN_PASSWORD = 8
_ID_RE = re.compile(r"^shard://id/([A-Za-z0-9_\-]{43})(?:#(.{0,100}))?$")
PASSWORD_AAD = b"shard:link-password:v1"
PERSON_INFO = b"shard:link-person:v1"


class LinkLockedError(Exception):
    """The link needs a password (``needs`` = "password") or is for someone else ("person")."""

    def __init__(self, needs: str, message: str) -> None:
        super().__init__(message)
        self.needs = needs


def b64u(raw: bytes) -> str:
    return base64.urlsafe_b64encode(raw).decode().rstrip("=")


def unb64u(text: str) -> bytes:
    return base64.urlsafe_b64decode(text + "=" * (-len(text) % 4))


# --- identity ------------------------------------------------------------------


def identity_private(master) -> X25519PrivateKey:
    seed = HKDF(algorithm=hashes.SHA256(), length=32, salt=None, info=b"shard:identity:v1").derive(master._raw)
    return X25519PrivateKey.from_private_bytes(seed)


def public_bytes(priv: X25519PrivateKey) -> bytes:
    return priv.public_key().public_bytes(Encoding.Raw, PublicFormat.Raw)


def my_id(master, name: str = "") -> str:
    """The text a user hands to people who want to share with them."""
    clean = re.sub(r"[\x00-\x1f#]", "", name or "")[:60]
    return f"shard://id/{b64u(public_bytes(identity_private(master)))}" + (f"#{clean}" if clean else "")


def parse_id(text: str) -> tuple[bytes, str]:
    m = _ID_RE.fullmatch((text or "").strip())
    if not m:
        raise ValueError("That isn't a SharD ID. It starts with shard://id/")
    raw = unb64u(m.group(1))
    if len(raw) != 32:
        raise ValueError("That SharD ID is incomplete")
    return raw, (m.group(2) or "").strip()


def fingerprint(pub: bytes) -> str:
    """Short code both people can compare to be sure the ID is right."""
    h = hashes.Hash(hashes.SHA256())
    h.update(pub)
    d = h.finalize().hex()[:16]
    return " ".join(d[i:i + 4] for i in range(0, 16, 4))


# --- the part after # ------------------------------------------------------------


def _scrypt(password: str, salt: bytes) -> bytes:
    return Scrypt(salt=salt, length=32, n=2**15, r=8, p=1).derive(password.encode("utf-8"))


def lock_with_password(key: bytes, password: str) -> str:
    if len(password or "") < MIN_PASSWORD:
        raise ValueError(f"Use a password of at least {MIN_PASSWORD} characters")
    salt, nonce = os.urandom(SALT), os.urandom(NONCE)
    sealed = AESGCM(_scrypt(password, salt)).encrypt(nonce, key, PASSWORD_AAD)
    return "p." + b64u(salt + nonce + sealed)


def _person_key(shared: bytes, eph: bytes, recipient: bytes) -> bytes:
    return HKDF(algorithm=hashes.SHA256(), length=32, salt=eph + recipient, info=PERSON_INFO).derive(shared)


def lock_for_person(key: bytes, recipient_pub: bytes) -> str:
    eph = X25519PrivateKey.generate()
    eph_pub = public_bytes(eph)
    shared = eph.exchange(X25519PublicKey.from_public_bytes(recipient_pub))
    nonce = os.urandom(NONCE)
    sealed = AESGCM(_person_key(shared, eph_pub, recipient_pub)).encrypt(nonce, key, recipient_pub)
    return "r." + b64u(eph_pub + nonce + sealed)


def kind_of(fragment: str) -> str:
    return {"p.": "password", "r.": "person"}.get(fragment[:2], "plain")


def unlock(fragment: str, password: str | None = None, masters=()) -> bytes:
    """The link key, or LinkLockedError saying what is missing."""
    kind = kind_of(fragment)
    if kind == "plain":
        key = unb64u(fragment)
    elif kind == "password":
        raw = unb64u(fragment[2:])
        if len(raw) != SALT + NONCE + KEY_BYTES + 16:
            raise ValueError("That SharD link is incomplete")
        if not password:
            raise LinkLockedError("password", "This link is protected with a password")
        salt, nonce, sealed = raw[:SALT], raw[SALT:SALT + NONCE], raw[SALT + NONCE:]
        try:
            key = AESGCM(_scrypt(password, salt)).decrypt(nonce, sealed, PASSWORD_AAD)
        except InvalidTag:
            raise LinkLockedError("password", "That password is wrong") from None
    else:
        raw = unb64u(fragment[2:])
        if len(raw) != 32 + NONCE + KEY_BYTES + 16:
            raise ValueError("That SharD link is incomplete")
        eph, nonce, sealed = raw[:32], raw[32:32 + NONCE], raw[32 + NONCE:]
        key = None
        for master in masters:
            priv = identity_private(master)
            mine = public_bytes(priv)
            try:
                shared = priv.exchange(X25519PublicKey.from_public_bytes(eph))
                key = AESGCM(_person_key(shared, eph, mine)).decrypt(nonce, sealed, mine)
                break
            except (InvalidTag, ValueError):
                continue
        if key is None:
            raise LinkLockedError("person", "This link was shared with someone else, so it can't be opened here")
    if len(key) != KEY_BYTES:
        raise ValueError("That SharD link is incomplete")
    return key
