"""A slow, rate-limited network in front of FakeDiscord, for speed tests and
the transfer benchmark (tools/bench_transfers.py).

The model, per request:

- ``latency`` seconds of round trip and server time;
- the body moves at ``per_conn`` bytes/s, or the link's ``total`` bytes/s
  shared by every transfer running at that moment, whichever is lower;
- creating a message is limited per channel like Discord does (``post_limit``
  per ``post_window`` seconds), answered with ``X-RateLimit-Remaining`` /
  ``X-RateLimit-Reset-After`` headers and 429 + ``retry_after`` when exceeded.

The numbers are assumptions about a typical home connection to Discord, not
measurements of Discord.
"""

from __future__ import annotations

import re
import threading
import time
from dataclasses import dataclass, field

import httpx

from tests.fake_discord import FakeDiscord


@dataclass
class NetModel:
    latency: float = 0.12
    up_per_conn: float = 6e6
    up_total: float = 25e6
    down_per_conn: float = 12e6
    down_total: float = 60e6
    post_limit: int = 5
    post_window: float = 5.0


@dataclass
class Stats:
    requests: int = 0
    limited: int = 0  # 429 answers
    max_parallel: int = 0
    by_route: dict = field(default_factory=dict)


class SimNetwork:
    def __init__(self, fake: FakeDiscord, model: NetModel = NetModel()) -> None:
        self.fake = fake
        self.model = model
        self.stats = Stats()
        self._lock = threading.Lock()
        self._active_up = 0
        self._active_down = 0
        self._posts: dict[str, list[float]] = {}  # channel -> times of recent posts

    def api(self) -> httpx.Client:
        return httpx.Client(transport=httpx.MockTransport(self._api))

    def cdn(self) -> httpx.Client:
        return httpx.Client(transport=httpx.MockTransport(self._cdn))

    def _move(self, nbytes: int, up: bool) -> None:
        m = self.model
        with self._lock:
            if up:
                self._active_up += 1
                share = min(m.up_per_conn, m.up_total / self._active_up)
            else:
                self._active_down += 1
                share = min(m.down_per_conn, m.down_total / self._active_down)
            self.stats.max_parallel = max(self.stats.max_parallel, self._active_up + self._active_down)
        try:
            time.sleep(m.latency + nbytes / share)
        finally:
            with self._lock:
                if up:
                    self._active_up -= 1
                else:
                    self._active_down -= 1

    def _api(self, req: httpx.Request) -> httpx.Response:
        path = req.url.path.removeprefix("/api/v10")
        route = f"{req.method} " + re.sub(r"\d{3,}", "{id}", path)
        with self._lock:
            self.stats.requests += 1
            self.stats.by_route[route] = self.stats.by_route.get(route, 0) + 1
        headers = {}
        m = re.fullmatch(r"/channels/(\d+)/messages", path)
        if m and req.method == "POST":
            now = time.monotonic()
            with self._lock:
                times = [t for t in self._posts.get(m.group(1), []) if now - t < self.model.post_window]
                if len(times) >= self.model.post_limit:
                    wait = self.model.post_window - (now - times[0])
                    self._posts[m.group(1)] = times
                    self.stats.limited += 1
                    return httpx.Response(429, json={"retry_after": round(wait, 3), "global": False},
                                          headers={"Retry-After": str(max(1, int(wait + 0.999)))})
                times.append(now)
                self._posts[m.group(1)] = times
                remaining = self.model.post_limit - len(times)
                reset = self.model.post_window - (now - times[0])
            headers = {"X-RateLimit-Limit": str(self.model.post_limit),
                       "X-RateLimit-Remaining": str(remaining),
                       "X-RateLimit-Reset-After": f"{reset:.3f}",
                       "X-RateLimit-Bucket": "messages-post"}
        self._move(len(req.content or b""), up=True)
        with self._lock:
            resp = self.fake._api(req)
        resp.headers.update(headers)
        return resp

    def _cdn(self, req: httpx.Request) -> httpx.Response:
        with self._lock:
            resp = self.fake._cdn(req)
        body = resp.content
        self._move(len(body), up=False)
        return resp
