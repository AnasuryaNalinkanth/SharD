"""Serve byte ranges of a stored file by fetching only the pieces they cover.

This is what lets the viewer play a video or open a PDF without rebuilding
the whole file first: the player asks for a range (HTTP ``Range``), and only
the pieces overlapping it are fetched, decrypted and checked against their
SHA-256 in the manifest. Recently used pieces stay in a small memory cache,
because players re-read the same areas (headers, the index at the end of an
MP4) and seek back and forth. The piece after the one being played is
fetched ahead in the background so playback over Discord doesn't stall at
every piece boundary.

Unlike a full restore, a streamed range is checked piece by piece only; the
whole-file SHA-256 is checked on Download.
"""

from __future__ import annotations

import logging
import threading
from collections import OrderedDict
from collections.abc import Callable, Iterator
from concurrent.futures import Future, ThreadPoolExecutor

from app.services.chunk_io import cipher_for, read_chunk
from app.services.encryption import Keyring
from app.services.manifest import ChunkEntry, Manifest
from app.services.retry import NO_RETRY, RetryPolicy
from app.storage.base import StorageAdapter

log = logging.getLogger("shard.streaming")

YIELD_BYTES = 256 * 1024  # send pieces on in small blocks


class RangeNotSatisfiable(ValueError):
    pass


def parse_range(header: str | None, size: int) -> tuple[int, int] | None:
    """Parse a single ``bytes=a-b`` range into inclusive ``(start, end)``.

    Returns None when there is no usable Range header (serve the whole file).
    Several ranges in one header are answered as the whole file too, which
    HTTP allows. Raises RangeNotSatisfiable for a range past the end.
    """
    if not header or not header.startswith("bytes="):
        return None
    spec = header[len("bytes="):].strip()
    if "," in spec or "-" not in spec:
        return None
    first, _, last = spec.partition("-")
    first, last = first.strip(), last.strip()
    try:
        if first == "":  # suffix: the last N bytes
            n = int(last)
            if n <= 0 or size == 0:
                raise RangeNotSatisfiable(header)
            return max(0, size - n), size - 1
        start = int(first)
        end = int(last) if last else size - 1
    except ValueError:
        return None
    if start >= size:
        raise RangeNotSatisfiable(header)
    if start < 0 or end < start:
        return None
    return start, min(end, size - 1)


class ChunkCache:
    """Decrypted, verified pieces kept in memory, least recently used out.

    Bounded by bytes. Pieces are keyed by (file id, sequence); a file's pieces
    never change (a new upload is a new file id), so entries never go stale.
    """

    def __init__(self, max_bytes: int = 160 * 1024 * 1024, prefetch_workers: int = 3) -> None:
        self.max_bytes = max_bytes
        self._items: OrderedDict[tuple[str, int], bytes] = OrderedDict()
        self._size = 0
        self._lock = threading.Lock()
        self._inflight: dict[tuple[str, int], Future] = {}
        self._pool = ThreadPoolExecutor(max_workers=prefetch_workers, thread_name_prefix="shard-prefetch")

    def _put(self, key: tuple[str, int], data: bytes) -> None:
        if len(data) > self.max_bytes:
            return
        with self._lock:
            if key in self._items:
                return
            self._items[key] = data
            self._size += len(data)
            while self._size > self.max_bytes:
                _, old = self._items.popitem(last=False)
                self._size -= len(old)

    def _cached(self, key: tuple[str, int]) -> bytes | None:
        with self._lock:
            data = self._items.get(key)
            if data is not None:
                self._items.move_to_end(key)
            return data

    def get(self, key: tuple[str, int], fetch: Callable[[], bytes]) -> bytes:
        """Return the piece, fetching it (or joining a fetch already running)."""
        data = self._cached(key)
        if data is not None:
            return data
        with self._lock:
            pending = self._inflight.get(key)
        if pending is not None:
            try:
                return pending.result()
            except Exception:
                pass  # the prefetch failed; try ourselves and report our own error
        data = fetch()
        self._put(key, data)
        return data

    def prefetch(self, key: tuple[str, int], fetch: Callable[[], bytes]) -> None:
        with self._lock:
            if key in self._items or key in self._inflight:
                return

            def run() -> bytes:
                try:
                    data = fetch()
                    self._put(key, data)
                    return data
                finally:
                    with self._lock:
                        self._inflight.pop(key, None)

            try:
                self._inflight[key] = self._pool.submit(run)
            except RuntimeError:  # pool shut down (app closing)
                pass

    def forget(self, file_id: str) -> None:
        with self._lock:
            for key in [k for k in self._items if k[0] == file_id]:
                self._size -= len(self._items.pop(key))

    def close(self) -> None:
        self._pool.shutdown(wait=False, cancel_futures=True)
        with self._lock:
            self._items.clear()
            self._size = 0


class RangeReader:
    """Reads verified plaintext from one stored file, piece by piece."""

    def __init__(
        self,
        file_id: str,
        manifest: Manifest,
        adapter: StorageAdapter,
        cache: ChunkCache,
        retry: RetryPolicy = NO_RETRY,
        keyring: Keyring | None = None,
    ) -> None:
        manifest.validate()
        self.file_id = file_id
        self.manifest = manifest
        self.adapter = adapter
        self.cache = cache
        self.retry = retry
        self.cipher = cipher_for(manifest, keyring)  # fails early if the key is missing

    @property
    def size(self) -> int:
        return self.manifest.size_bytes

    def _fetcher(self, chunk: ChunkEntry) -> Callable[[], bytes]:
        return lambda: read_chunk(self.adapter, chunk, self.cipher, self.retry)

    def piece(self, seq: int) -> bytes:
        chunk = self.manifest.chunks[seq]
        return self.cache.get((self.file_id, seq), self._fetcher(chunk))

    def _prefetch(self, seq: int) -> None:
        if seq < len(self.manifest.chunks):
            chunk = self.manifest.chunks[seq]
            self.cache.prefetch((self.file_id, seq), self._fetcher(chunk))

    def warm(self, start: int = 0) -> None:
        """Before playback: fetch the piece at ``start``, the one after it
        and the last piece (MP4s often keep their index at the end) in the
        background, so the player's first requests are answered from memory."""
        n = len(self.manifest.chunks)
        if not n:
            return
        first = self.first_piece_index(start)
        for seq in dict.fromkeys((first, first + 1, n - 1)):
            self._prefetch(seq)

    def first_piece_index(self, start: int) -> int:
        return start // self.manifest.chunk_size

    def iter_range(self, start: int, end: int, first: bytes | None = None) -> Iterator[bytes]:
        """Yield bytes ``start..end`` (inclusive). ``first`` is the already
        fetched piece holding ``start`` (lets the caller fail before headers)."""
        if self.size == 0:
            return
        cs = self.manifest.chunk_size
        seq = start // cs
        pos = start
        while pos <= end:
            data = first if (first is not None and seq == start // cs) else self.piece(seq)
            self._prefetch(seq + 1)
            if self.manifest.chunk_size >= 4_000_000:  # big pieces (up to 20 MB): two ahead
                self._prefetch(seq + 2)
            lo = pos - seq * cs
            hi = min(len(data), end - seq * cs + 1)
            for i in range(lo, hi, YIELD_BYTES):
                yield data[i : min(hi, i + YIELD_BYTES)]
            pos = (seq + 1) * cs
            seq += 1
