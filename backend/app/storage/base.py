"""Provider-neutral storage adapter interface.

The file engine talks only to this interface, so providers can be swapped
without touching chunking or reconstruction. Storage references are opaque
strings chosen by the provider; they are never public URLs.
"""

from __future__ import annotations

from abc import ABC, abstractmethod
from collections.abc import Iterator
from dataclasses import dataclass


class StorageError(Exception):
    """Base class for storage adapter failures. Not retried by default."""


class TransientStorageError(StorageError):
    """A failure that may succeed on retry (timeouts, rate limits, hiccups)."""


class ObjectTooLargeError(StorageError):
    """The object exceeds the provider's per-object size cap."""


class ObjectNotFoundError(StorageError):
    """No object exists for the given reference."""


@dataclass(frozen=True)
class ProviderCapabilities:
    name: str
    max_object_bytes: int
    can_list: bool = False


class StorageAdapter(ABC):
    """Stores and retrieves bounded-size binary objects."""

    @property
    @abstractmethod
    def capabilities(self) -> ProviderCapabilities: ...

    @abstractmethod
    def put(self, data: bytes) -> str:
        """Store ``data`` and return an opaque storage reference."""

    @abstractmethod
    def get(self, ref: str) -> bytes:
        """Return the bytes stored under ``ref``."""

    @abstractmethod
    def delete(self, ref: str) -> None:
        """Delete ``ref``. Deleting a missing object is not an error."""

    @abstractmethod
    def health_check(self) -> bool:
        """Return True if the provider is usable."""

    def list_refs(self) -> Iterator[str]:
        """Yield every stored reference. Only if ``capabilities.can_list``."""
        raise NotImplementedError(f"{self.capabilities.name} cannot list objects")
