"""Time an upload and a download over a simulated Discord connection.

    python -m tools.bench_transfers [size_mb] [--chunk BYTES]

Uses FakeDiscord behind tests/sim_network.py (latency, bandwidth, Discord's
per-channel message rate limit), the real Discord adapter, encryption and
engine code. Prints where the time went: encryption/hashing, HTTP, and
waiting on rate limits. The network numbers are a model of a home
connection, not a measurement of Discord itself.
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import sys
import tempfile
import threading
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from app.core.config import DEFAULT_DISCORD_MAX_UPLOAD_BYTES  # noqa: E402
from app.services import encryption  # noqa: E402
from app.services.encryption import OVERHEAD, Keyring  # noqa: E402
from app.services.engine import FileEngine  # noqa: E402
from app.services.manifest_store import ManifestStore  # noqa: E402
from app.services.reconstruction import restore_resumable  # noqa: E402
from app.services.retry import RetryPolicy  # noqa: E402
from app.storage import discord as discord_mod  # noqa: E402
from app.storage.discord import DiscordStorageAdapter  # noqa: E402
from tests.fake_discord import TOKEN, FakeDiscord  # noqa: E402
from tests.sim_network import NetModel, SimNetwork  # noqa: E402


class Clock:
    def __init__(self) -> None:
        self.lock = threading.Lock()
        self.t: dict[str, float] = {}
        self.n: dict[str, int] = {}

    def add(self, key: str, dt: float) -> None:
        with self.lock:
            self.t[key] = self.t.get(key, 0.0) + dt
            self.n[key] = self.n.get(key, 0) + 1

    def wrap(self, owner, name: str, key: str) -> None:
        real = getattr(owner, name)

        def timed(*a, **kw):
            t0 = time.perf_counter()
            try:
                return real(*a, **kw)
            finally:
                self.add(key, time.perf_counter() - t0)

        setattr(owner, name, timed)


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("size_mb", nargs="?", type=int, default=100)
    ap.add_argument("--chunk", type=int, default=0, help="chunk size in bytes (default: the app's)")
    args = ap.parse_args()

    from app.core.config import DEFAULT_CHUNK_SIZE_BYTES

    chunk = args.chunk or DEFAULT_CHUNK_SIZE_BYTES
    clock = Clock()
    clock.wrap(encryption.FileCipher, "encrypt", "encrypt")
    clock.wrap(encryption.FileCipher, "decrypt", "decrypt")
    clock.wrap(DiscordStorageAdapter, "put", "http put")
    clock.wrap(DiscordStorageAdapter, "get", "http get")

    class SleepSpy:  # rate-limit waits inside the adapter
        def __getattr__(self, name):
            return getattr(time, name)

        @staticmethod
        def sleep(s):
            t0 = time.perf_counter()
            time.sleep(s)
            clock.add("rate-limit wait", time.perf_counter() - t0)

    discord_mod.time = SleepSpy()  # type: ignore[assignment]
    work = Path(tempfile.mkdtemp(prefix="shard-bench-"))
    try:
        fake = FakeDiscord()
        net = SimNetwork(fake, NetModel())
        ch = fake.add_channel("shard-storage")
        adapter = DiscordStorageAdapter(TOKEN, ch, DEFAULT_DISCORD_MAX_UPLOAD_BYTES,
                                        client=net.api(), cdn_client=net.cdn())
        engine = FileEngine(adapter, ManifestStore(work / "m"), chunk, work / "st",
                            retry=RetryPolicy(attempts=3, base_delay=0.2), keyring=Keyring(work / "k"))
        src = work / "src.bin"
        with open(src, "wb") as f:
            for _ in range(args.size_mb):
                f.write(os.urandom(1_000_000))
        size = src.stat().st_size

        t0 = time.perf_counter()
        fid, manifest = engine.store_file(src, "bench.bin")
        up = time.perf_counter() - t0
        lim = getattr(adapter, "limiter", None)
        if lim is not None:
            clock.add("rate-limit wait", lim.waited)
            lim.waited = 0.0
        up_clock = dict(clock.t)
        clock.t.clear()
        clock.n.clear()

        adapter._urls.clear()  # a download on another day: links must be fetched again
        t0 = time.perf_counter()
        restore_resumable(manifest, adapter, work / "out.part", retry=engine.retry, keyring=engine.keyring)
        down = time.perf_counter() - t0
        if lim is not None and lim.waited:
            clock.add("rate-limit wait", lim.waited)
        assert (work / "out.part").stat().st_size == size

        result = {
            "size_mb": round(size / 1e6, 1), "chunk_bytes": chunk, "chunks": len(manifest.chunks),
            "upload_s": round(up, 2), "upload_MBps": round(size / 1e6 / up, 2),
            "download_s": round(down, 2), "download_MBps": round(size / 1e6 / down, 2),
            "upload_time_in": {k: round(v, 2) for k, v in up_clock.items()},
            "download_time_in": {k: round(v, 2) for k, v in clock.t.items()},
            "note": "times in each step are summed over threads, so they can exceed the wall time",
            "requests": net.stats.requests, "rate_limited_429": net.stats.limited,
            "max_parallel_requests": net.stats.max_parallel, "by_route": net.stats.by_route,
            "model": NetModel().__dict__,
        }
        print(json.dumps(result, indent=1))
    finally:
        shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    main()
