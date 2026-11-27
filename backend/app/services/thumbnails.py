"""Small cached previews for images.

Thumbnails are derived assets: kept in their own cache folder, never in place
of the original, and deleted with it. Decoding is bounded by a pixel limit,
and any decode problem simply means "no thumbnail".
"""

from __future__ import annotations

import os
import re
import warnings
from datetime import datetime, timedelta, timezone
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

    def dhash(self, file_id: str) -> int | None:
        """64-bit difference hash of the thumbnail: equal for the same picture
        resized or re-saved. None without a thumbnail."""
        try:
            with Image.open(self.path(file_id)) as im:
                g = im.convert("L").resize((9, 8), Image.Resampling.LANCZOS)
                px = g.tobytes()
        except Exception:
            return None
        bits = 0
        for row in range(8):
            for col in range(8):
                bits = (bits << 1) | (px[row * 9 + col] > px[row * 9 + col + 1])
        return bits

    def delete(self, file_id: str) -> None:
        self.path(file_id).unlink(missing_ok=True)

    def ids(self) -> set[str]:
        return {p.stem for p in self.root.glob("*.webp") if _ID_RE.fullmatch(p.stem)}


Image.MAX_IMAGE_PIXELS = MAX_PIXELS


_EXIF_DT = re.compile(r"^(\d{4}):(\d{2}):(\d{2}) (\d{2}):(\d{2}):(\d{2})")
_OFFSET = re.compile(r"^([+-])(\d{2}):(\d{2})$")


def taken_at(source: Path | str) -> float | None:
    """When a photo was taken, from its EXIF DateTimeOriginal (or DateTime).
    EXIF times are local; OffsetTimeOriginal is used when present, otherwise
    this PC's time zone. None when there is no usable date."""
    try:
        with Image.open(source) as im:
            exif = im.getexif()
            sub = exif.get_ifd(0x8769)
            raw = sub.get(0x9003) or exif.get(0x0132)
            offset = sub.get(0x9011)
    except Exception:
        return None
    m = _EXIF_DT.match(str(raw or "").strip())
    if not m:
        return None
    try:
        dt = datetime(*map(int, m.groups()))
    except ValueError:
        return None
    o = _OFFSET.match(str(offset or "").strip())
    if o:
        delta = timedelta(hours=int(o.group(2)), minutes=int(o.group(3)))
        dt = dt.replace(tzinfo=timezone(delta if o.group(1) == "+" else -delta))
    try:
        ts = dt.timestamp()
    except (OverflowError, OSError, ValueError):
        return None
    return ts if 0 < ts < 4_102_444_800 else None  # 1970..2100
