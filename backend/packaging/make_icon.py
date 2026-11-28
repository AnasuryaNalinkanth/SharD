"""Draw the SharD app icon (accent square + shard bolt) as a multi-size .ico."""

import sys
from pathlib import Path

from PIL import Image, ImageDraw

ACCENT = (10, 108, 100, 255)  # lagoon, as in the app


def draw(size: int) -> Image.Image:
    s = size / 32
    im = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    d = ImageDraw.Draw(im)
    d.rounded_rectangle((0, 0, size - 1, size - 1), radius=8 * s, fill=ACCENT)
    pts = [(19.5, 6), (9, 15), (16, 15), (12.5, 26), (23, 17), (16, 17)]
    d.polygon([(x * s, y * s) for x, y in pts], fill=(255, 255, 255, 255))
    return im


if __name__ == "__main__":
    out = Path(sys.argv[1])
    out.parent.mkdir(parents=True, exist_ok=True)
    big = draw(256)
    big.save(out, sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)])
    print(out)
