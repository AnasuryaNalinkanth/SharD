"""Pacing for Discord: per-route rate-limit buckets and an adaptive limit on
how many pieces move at once.

Discord answers every call with ``X-RateLimit-Remaining`` and
``X-RateLimit-Reset-After`` for its route, and 429 + ``retry_after`` when a
bucket is empty (``global`` when the whole bot is limited). ``RateLimiter``
remembers that per route and makes callers wait for the reset instead of
sending a request that would be refused. ``AdaptiveConcurrency`` lets transfers
run several pieces at once (start 4), halves on a 429 and grows back by one
after a run of clean requests.
"""

from __future__ import annotations

import threading
import time
from collections.abc import Callable
from contextlib import contextmanager


class RateLimiter:
    def __init__(self, clock: Callable[[], float] = time.monotonic,
                 sleep: Callable[[float], None] = time.sleep, max_wait: float = 60.0) -> None:
        self._clock = clock
        self._sleep = sleep
        self.max_wait = max_wait
        self._lock = threading.Lock()
        self._buckets: dict[str, list[float]] = {}  # route -> [remaining, reset_at]
        self._global_until = 0.0
        self.waited = 0.0  # seconds spent waiting (for the benchmark and tests)

    def acquire(self, route: str) -> None:
        """Wait until a request on ``route`` would be allowed, and count it."""
        while True:
            with self._lock:
                now = self._clock()
                wait = max(0.0, self._global_until - now)
                b = self._buckets.get(route)
                if b is not None and b[1] <= now:
                    del self._buckets[route]  # reset passed; the next answer tells us the new state
                    b = None
                if b is not None and b[0] <= 0:
                    wait = max(wait, b[1] - now)
                if wait <= 0:
                    if b is not None:
                        b[0] -= 1  # reserve a request from the bucket
                    return
            wait = min(wait, self.max_wait)
            self.waited += wait
            self._sleep(wait)

    def update(self, route: str, headers) -> None:
        remaining = headers.get("X-RateLimit-Remaining")
        reset_after = headers.get("X-RateLimit-Reset-After")
        if remaining is None or reset_after is None:
            return
        try:
            rem, reset = int(float(remaining)), float(reset_after)
        except ValueError:
            return
        with self._lock:
            self._buckets[route] = [rem, self._clock() + min(reset, self.max_wait)]

    def limited(self, route: str, retry_after: float, is_global: bool = False) -> None:
        """A 429: nothing more on this route (or anywhere, if global) until then."""
        with self._lock:
            until = self._clock() + min(max(retry_after, 0.0), self.max_wait)
            if is_global:
                self._global_until = max(self._global_until, until)
            else:
                self._buckets[route] = [0, until]


class AdaptiveConcurrency:
    def __init__(self, start: int = 4, low: int = 1, high: int = 8, grow_after: int = 8) -> None:
        self.low, self.high = low, high
        self.limit = max(low, min(start, high))
        self.grow_after = grow_after
        self._active = 0
        self._clean = 0
        self._cond = threading.Condition()

    @contextmanager
    def slot(self):
        with self._cond:
            while self._active >= self.limit:
                self._cond.wait()
            self._active += 1
        try:
            yield
        finally:
            with self._cond:
                self._active -= 1
                self._cond.notify_all()

    def on_limited(self) -> None:
        with self._cond:
            self.limit = max(self.low, self.limit // 2)
            self._clean = 0

    def on_success(self) -> None:
        with self._cond:
            self._clean += 1
            if self._clean >= self.grow_after and self.limit < self.high:
                self.limit += 1
                self._clean = 0
                self._cond.notify_all()


@contextmanager
def slot_of(adapter):
    """The adapter's transfer slot, or nothing for adapters without one."""
    par = getattr(adapter, "parallel", None)
    if par is None:
        yield
    else:
        with par.slot():
            yield


def workers_for(adapter) -> int:
    par = getattr(adapter, "parallel", None)
    return par.high if par is not None else 1


def limit_of(adapter) -> int:
    """How many pieces may move at once right now (the adaptive limit)."""
    par = getattr(adapter, "parallel", None)
    return max(1, par.limit) if par is not None else 1
