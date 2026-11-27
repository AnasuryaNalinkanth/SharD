"""Bounded retries with exponential backoff for transient storage errors."""

from __future__ import annotations

import time
from collections.abc import Callable
from dataclasses import dataclass
from typing import TypeVar

from app.storage.base import TransientStorageError

T = TypeVar("T")


@dataclass(frozen=True)
class RetryPolicy:
    attempts: int = 3
    base_delay: float = 0.2
    max_delay: float = 2.0

    def __post_init__(self) -> None:
        if self.attempts < 1:
            raise ValueError("attempts must be at least 1")

    def delay_for(self, attempt: int) -> float:
        """Delay after failed attempt number ``attempt`` (1-based)."""
        return min(self.max_delay, self.base_delay * (2 ** (attempt - 1)))


NO_RETRY = RetryPolicy(attempts=1, base_delay=0.0)


def call_with_retries(fn: Callable[[], T], policy: RetryPolicy) -> T:
    """Run ``fn``; retry only on TransientStorageError, up to ``policy.attempts``."""
    for attempt in range(1, policy.attempts + 1):
        try:
            return fn()
        except TransientStorageError:
            if attempt == policy.attempts:
                raise
            delay = policy.delay_for(attempt)
            if delay > 0:
                time.sleep(delay)
    raise AssertionError("unreachable")
