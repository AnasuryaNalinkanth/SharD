"""Server-side encryption of stored pieces (AES-256-GCM, `cryptography` library).

Scheme ``aes-256-gcm-v1``:

- Each install has one or more 256-bit master keys in a keyring folder on the
  user's PC. The newest is the primary; older or recovered keys stay so their
  files remain readable. A key is identified by ``key_id`` (first 16 hex chars
  of its SHA-256), recorded in each manifest's ``key_ref``.
- Each file gets its own random 256-bit data key, stored in the manifest only
  in wrapped form: AES-GCM under the master key, bound to the file's id.
- Each piece is stored as ``nonce (12 bytes) || ciphertext || tag (16 bytes)``
  with a fresh random nonce, and associated data binding it to the file id and
  its sequence number, so swapping or reordering pieces fails authentication.

This protects pieces from the storage provider. It is not end-to-end: anyone
with the master key (the user's PC, or their recovery key) can read the files.
Without the master key the stored pieces cannot be decrypted, so the user is
shown a recovery key to keep somewhere safe.
"""

from __future__ import annotations

import base64
import hashlib
import os
import re
from pathlib import Path

from cryptography.exceptions import InvalidTag
from cryptography.hazmat.primitives.ciphers.aead import AESGCM

from app.services.integrity import ChunkCorruptError, ManifestError

SCHEME = "aes-256-gcm-v1"
NONCE_BYTES = 12
TAG_BYTES = 16
OVERHEAD = NONCE_BYTES + TAG_BYTES
KEY_BYTES = 32
_HEX_RE = re.compile(r"^[0-9a-f]{64}$")


class MissingKeyError(ManifestError):
    """The manifest was encrypted with a master key this install doesn't have."""


class MasterKey:
    def __init__(self, raw: bytes) -> None:
        if len(raw) != KEY_BYTES:
            raise ValueError("master key must be 32 bytes")
        self._raw = raw
        self.key_id = hashlib.sha256(raw).hexdigest()[:16]
        self.aead = AESGCM(raw)

    def __repr__(self) -> str:  # never print key material
        return f"MasterKey(key_id={self.key_id!r})"

    @property
    def key_ref(self) -> str:
        return f"master:{self.key_id}"

    @classmethod
    def generate(cls) -> "MasterKey":
        return cls(AESGCM.generate_key(bit_length=256))

    def recovery_key(self) -> str:
        """Human-copyable form: 64 hex characters in groups of 8."""
        h = self._raw.hex()
        return "-".join(h[i : i + 8] for i in range(0, 64, 8))

    @classmethod
    def from_recovery_key(cls, text: str) -> "MasterKey":
        h = re.sub(r"[\s-]", "", text or "").lower()
        if not _HEX_RE.fullmatch(h):
            raise ValueError("A recovery key is 64 letters and digits (0-9, a-f), optionally in groups")
        return cls(bytes.fromhex(h))

    def derive(self, info: bytes) -> bytes:
        """A separate 32-byte key for another purpose (HKDF-SHA256), so the
        master key itself is never used outside this class."""
        from cryptography.hazmat.primitives import hashes
        from cryptography.hazmat.primitives.kdf.hkdf import HKDF

        return HKDF(algorithm=hashes.SHA256(), length=KEY_BYTES, salt=None, info=info).derive(self._raw)

    def seal(self, data: bytes, context: bytes) -> bytes:
        nonce = os.urandom(NONCE_BYTES)
        return nonce + self.aead.encrypt(nonce, data, context)

    def open(self, blob: bytes, context: bytes) -> bytes:
        if len(blob) < OVERHEAD:
            raise InvalidTag()
        return self.aead.decrypt(blob[:NONCE_BYTES], blob[NONCE_BYTES:], context)


class Keyring:
    """Master keys stored as files: ``<key_id>.key`` (raw 32 bytes) plus a
    ``primary`` file naming the key used for new uploads."""

    def __init__(self, root: Path | str) -> None:
        self.root = Path(root)
        self.root.mkdir(parents=True, exist_ok=True)
        self._keys: dict[str, MasterKey] = {}
        for p in self.root.glob("*.key"):
            raw = p.read_bytes()
            if len(raw) == KEY_BYTES:
                k = MasterKey(raw)
                self._keys[k.key_id] = k
        primary_file = self.root / "primary"
        primary_id = primary_file.read_text().strip() if primary_file.exists() else ""
        if primary_id not in self._keys:
            k = self._keys[next(iter(self._keys))] if self._keys else self.add(MasterKey.generate())
            primary_id = k.key_id
            primary_file.write_text(primary_id)
        self.primary = self._keys[primary_id]

    def add(self, key: MasterKey) -> MasterKey:
        path = self.root / f"{key.key_id}.key"
        if not path.exists():
            tmp = path.with_suffix(".tmp")
            tmp.write_bytes(key._raw)
            os.replace(tmp, path)
        self._keys[key.key_id] = key
        return key

    def set_primary(self, key_id: str) -> None:
        """New uploads (and the file-list backup) use this key from now on."""
        key = self._keys[key_id]
        tmp = self.root / "primary.tmp"
        tmp.write_text(key_id)
        os.replace(tmp, self.root / "primary")
        self.primary = key

    def remove(self, key_id: str) -> None:
        """Forget a key on this PC (after a key change). Never the primary."""
        if key_id == self.primary.key_id:
            raise ValueError("The key in use can't be removed")
        self._keys.pop(key_id, None)
        (self.root / f"{key_id}.key").unlink(missing_ok=True)

    def get(self, key_ref: str | None) -> MasterKey:
        key_id = (key_ref or "").removeprefix("master:")
        try:
            return self._keys[key_id]
        except KeyError:
            raise MissingKeyError(
                "This file was encrypted with a key this PC doesn't have. "
                "Add its recovery key under Storage."
            ) from None

    def all(self) -> list[MasterKey]:
        return list(self._keys.values())


class FileCipher:
    """Encrypts and decrypts one file's pieces with its own data key."""

    def __init__(self, data_key: bytes, file_uid: str) -> None:
        self._aead = AESGCM(data_key)
        self._uid = file_uid.encode()

    def _aad(self, sequence: int) -> bytes:
        return b"shard:chunk:v1|" + self._uid + b"|" + str(sequence).encode()

    @classmethod
    def create(cls, master: MasterKey, file_uid: str) -> tuple["FileCipher", str]:
        """New data key; returns the cipher and the wrapped key (base64)."""
        dek = AESGCM.generate_key(bit_length=256)
        wrapped = master.seal(dek, b"shard:dek:v1|" + file_uid.encode())
        return cls(dek, file_uid), base64.b64encode(wrapped).decode()

    @classmethod
    def open(cls, master: MasterKey, file_uid: str, wrapped_key: str) -> "FileCipher":
        try:
            dek = master.open(base64.b64decode(wrapped_key), b"shard:dek:v1|" + file_uid.encode())
        except (InvalidTag, ValueError) as exc:
            raise ManifestError("The file's key could not be unwrapped (wrong key or tampered manifest)") from exc
        return cls(dek, file_uid)

    def encrypt(self, sequence: int, plaintext: bytes) -> bytes:
        nonce = os.urandom(NONCE_BYTES)
        return nonce + self._aead.encrypt(nonce, plaintext, self._aad(sequence))

    def decrypt(self, sequence: int, blob: bytes) -> bytes:
        if len(blob) < OVERHEAD:
            raise ChunkCorruptError(f"Chunk {sequence} is too short to be valid")
        try:
            view = memoryview(blob)  # no copy of the (up to 20 MB) ciphertext
            return self._aead.decrypt(view[:NONCE_BYTES], view[NONCE_BYTES:], self._aad(sequence))
        except InvalidTag:
            raise ChunkCorruptError(
                f"Chunk {sequence} failed authentication (corrupted, swapped or tampered)"
            ) from None
