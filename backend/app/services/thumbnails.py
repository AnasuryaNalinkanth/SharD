"""Small cached previews for images.

Thumbnails are derived assets: kept in their own cache folder, never in place
of the original, and deleted with it. Decoding is bounded by a pixel limit,
and any decode problem simply means "no thumbnail".
"""

from __future__ import annotations

import os
import re
import warnings
from pathlib import Path

from PIL import Image, ImageOps

THUMB_PX = 320
MAX_PIXELS = 80_000_000
_ID_RE = re.compile(r"^[0-9a-f]{32}$")


class ThumbnailCache:
    def __init__(self, root: Path | str) -> None:
        self.root = Path(root).resolve()
        self.root.mkdir(parents=True, exist_ok=True)

    def path(self, file_id: str) -> Path:
        if not _ID_RE.fullmatch(file_id or ""):
            raise ValueError(f"Invalid file id: {file_id!r}")
        return self.root / f"{file_id}.webp"

    def has(self, file_id: str) -> bool:
        return self.path(file_id).is_file()

    def make(self, file_id: str, source: Path | str) -> bool:
        """Create a thumbnail from ``source``. Returns False if it isn't a
        decodable image within the limits."""
        dest = self.path(file_id)
        tmp = dest.with_suffix(".webp.tmp")
        try:
            with warnings.catch_warnings():
                warnings.simplefilter("error", Image.DecompressionBombWarning)
                with Image.open(source) as im:
                    if im.width * im.height > MAX_PIXELS:
                        return False
                    im.draft("RGB", (THUMB_PX * 2, THUMB_PX * 2))  # fast JPEG downscale
                    im = ImageOps.exif_transpose(im)
                    im.thumbnail((THUMB_PX, THUMB_PX))
                    if im.mode not in ("RGB", "RGBA"):
                        im = im.convert("RGBA" if "A" in im.getbands() else "RGB")
                    im.save(tmp, "WEBP", quality=75)
            os.replace(tmp, dest)
            return True
        except Exception:
            tmp.unlink(missing_ok=True)
            return False

    def delete(self, file_id: str) -> None:
        self.path(file_id).unlink(missing_ok=True)

    def ids(self) -> set[str]:
        return {p.stem for p in self.root.glob("*.webp") if _ID_RE.fullmatch(p.stem)}


Image.MAX_IMAGE_PIXELS = MAX_PIXELS
