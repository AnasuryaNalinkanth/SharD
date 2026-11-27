"""Persist manifests as JSON files, one per stored file.

This is the Phase 2 stand-in for the database (Phase 3). File ids are
server-generated UUID hex strings; anything else is rejected, so an id can
never point outside the store directory.
"""

from __future__ import annotations

import os
import re
import uuid
from collections.abc import Iterator
from pathlib import Path

from app.services.manifest import Manifest

_ID_RE = re.compile(r"^[0-9a-f]{32}$")


class UnknownFileError(KeyError):
    """No manifest exists for this file id."""


def new_file_id() -> str:
    return uuid.uuid4().hex


class ManifestStore:
    def __init__(self, root: Path | str) -> None:
        self.root = Path(root).resolve()
        self.root.mkdir(parents=True, exist_ok=True)

    def _path(self, file_id: str) -> Path:
        if not isinstance(file_id, str) or not _ID_RE.fullmatch(file_id):
            raise ValueError(f"Invalid file id: {file_id!r}")
        return self.root / f"{file_id}.json"

    def save(self, file_id: str, manifest: Manifest) -> None:
        manifest.validate()
        path = self._path(file_id)
        tmp = path.with_suffix(".json.tmp")
        try:
            with open(tmp, "w", encoding="utf-8") as f:
                f.write(manifest.to_json())
                f.flush()
                os.fsync(f.fileno())
            os.replace(tmp, path)
        except BaseException:
            tmp.unlink(missing_ok=True)
            raise

    def load(self, file_id: str) -> Manifest:
        path = self._path(file_id)
        try:
            text = path.read_text(encoding="utf-8")
        except FileNotFoundError as exc:
            raise UnknownFileError(file_id) from exc
        return Manifest.from_json(text)

    def exists(self, file_id: str) -> bool:
        return self._path(file_id).is_file()

    def delete(self, file_id: str) -> None:
        self._path(file_id).unlink(missing_ok=True)

    def ids(self) -> list[str]:
        return sorted(
            p.stem for p in self.root.glob("*.json") if _ID_RE.fullmatch(p.stem)
        )

    def items(self) -> Iterator[tuple[str, Manifest]]:
        for file_id in self.ids():
            yield file_id, self.load(file_id)

    def remove_stale_temp_files(self) -> int:
        removed = 0
        for p in self.root.glob("*.json.tmp"):
            p.unlink(missing_ok=True)
            removed += 1
        return removed
