"""A SharD with made-up files, for screenshots and UI work.

    python -m tools.demo_server [port]      (default 8765)

Opens nothing on Discord: files are stored locally in a temporary folder,
the "signed-in" user is a placeholder, and transfers shown are examples.
Prints the address to open (it carries the access token).
"""

from __future__ import annotations

import io
import random
import shutil
import sys
import tempfile
import time
from collections import deque
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from PIL import Image, ImageDraw  # noqa: E402

TOKEN = "demo-token-" + "0" * 24
DAY = 86_400


def _photo(seed: int, w: int, h: int) -> bytes:
    rnd = random.Random(seed)
    top = tuple(rnd.randint(30, 220) for _ in range(3))
    bottom = tuple(max(0, min(255, c + rnd.randint(-90, 60))) for c in top)
    img = Image.new("RGB", (w, h), top)
    d = ImageDraw.Draw(img)
    for y in range(h):
        t = y / h
        d.line([(0, y), (w, y)], fill=tuple(int(a + (b - a) * t) for a, b in zip(top, bottom)))
    for _ in range(rnd.randint(2, 5)):  # a few soft shapes: hills, sun, sea
        cx, cy, r = rnd.randint(0, w), rnd.randint(h // 3, h), rnd.randint(h // 6, h // 2)
        col = tuple(max(0, min(255, c + rnd.randint(-70, 70))) for c in bottom)
        d.ellipse([cx - r * 2, cy - r, cx + r * 2, cy + r], fill=col)
    buf = io.BytesIO()
    img.save(buf, "JPEG", quality=82)
    return buf.getvalue()


def populate(lib) -> None:
    from app.services.activity import ActivityLog

    now = time.time()
    tmp = Path(tempfile.mkdtemp(prefix="shard-demo-src-"))
    folders = {}
    for name in ("Trip to Lisbon", "Taxes 2025", "Music", "Work"):
        folders[name] = lib.create_folder(name)["id"]
    sub = lib.create_folder("Receipts", folders["Taxes 2025"])["id"]

    def add(name: str, data: bytes, folder: str = "", days_ago: float = 0, taken: float | None = None,
            star: bool = False):
        p = tmp / name
        p.write_bytes(data)
        info = lib.add(p, name, folder)
        when = now - days_ago * DAY
        path = lib.engine.store._path(info.id)
        import os

        os.utime(path, (when, when))
        if taken or star:
            lib._set_meta(info.id, backup=False, **({"taken_at": taken} if taken else {}), **({"starred": True} if star else {}))
        return info

    months = [0, 0, 0, 1, 1, 2, 2, 2, 2, 3, 5, 5, 8]
    n = 0
    for m, offset in enumerate(months):
        for k in range(random.Random(m).randint(3, 7)):
            n += 1
            w, h = random.Random(n).choice([(1200, 800), (800, 1200), (1200, 900), (1000, 1000)])
            days = offset * 30 + k * 2 + m % 3
            add(f"IMG_{2400 + n}.jpg", _photo(n, w, h), folders["Trip to Lisbon"] if offset == 1 else "",
                days_ago=days, taken=now - days * DAY, star=n % 9 == 0)
    add("Tax return 2025.pdf", b"%PDF-1.4\n" + b"0" * 180_000, folders["Taxes 2025"], days_ago=3, star=True)
    add("Pharmacy receipt.pdf", b"%PDF-1.4\n" + b"0" * 40_000, sub, days_ago=12)
    add("Q4 plan.docx", b"PK" + b"1" * 90_000, folders["Work"], days_ago=1)
    add("Budget.xlsx", b"PK" + b"2" * 60_000, folders["Work"], days_ago=6)
    add("Notes.txt", b"Shopping: bread, coffee, batteries\n" * 40, days_ago=0.2)
    add("Sintra walk.mp4", b"\x00\x00\x00\x18ftypmp42" + b"3" * 2_400_000, folders["Trip to Lisbon"], days_ago=33)
    add("Fado night.mp3", b"ID3" + b"4" * 900_000, folders["Music"], days_ago=40)
    add("Backup of phone.zip", b"PK" + b"5" * 3_000_000, days_ago=70)
    import os as _os

    if _os.environ.get("DEMO_MANY"):  # a long folder, to check windowed lists
        many = lib.create_folder("Scans (many)")["id"]
        for i in range(400):
            add(f"scan-{i:04d}.txt", f"page {i}".encode(), many, days_ago=i / 10)
    shutil.rmtree(tmp, ignore_errors=True)

    # activity: the actions above logged nothing (they bypass the API); add a believable history
    log: ActivityLog = lib.activity
    clock = [now - 9 * DAY]
    real_now = log.now
    log.now = lambda: clock[0]
    history = [
        (0, "sign_in", "Signed in with Discord as Ana"),
        (0.01, "bot_connected", "Connected your Discord bot to 'Ana's vault'"),
        (0.2, "upload", "Uploaded 42 photos from 'Trip to Lisbon' (96.4 MB)"),
        (1.1, "share_created", "Shared 'Trip to Lisbon' with a password, expires Dec 5"),
        (2.0, "sync_started", "Started syncing the folder C:\\Users\\Ana\\Pictures on this PC"),
        (3.4, "recovery_key_viewed", "Showed your recovery key on screen"),
        (5.2, "download", "Downloaded 'Tax return 2025.pdf' (180 KB) to 'Documents'"),
        (6.0, "trash", "Moved 3 files to the trash"),
        (6.01, "empty_trash", "Emptied the trash: 3 files deleted for good"),
        (7.5, "share_revoked", "Turned off the link to 'Trip to Lisbon'"),
        (8.2, "app_updated", "Updated SharD from 0.2.2 to 0.3.0"),
        (8.6, "upload", "Uploaded 'Q4 plan.docx' (90 KB)"),
        (8.9, "link_opened", "Opened a shared link to 'Wedding video' from Sam"),
        (8.95, "download", "Downloaded 'Budget.xlsx' (60 KB) to 'Downloads'"),
    ]
    for days, type_, text in history:
        clock[0] = now - 9 * DAY + days * DAY
        log.record(type_, text)
    log.now = real_now

    # transfers to show (not started; the worker isn't running in the demo)
    from app.services.transfers import Job

    tm = lib.transfers
    mono = time.monotonic()
    examples = [
        Job(id="a" * 32, kind="upload", name="Family video 2024.mp4", size=1_840_000_000, file_id="b" * 32,
            state="running", done_bytes=612_000_000, done_chunks=29, total_chunks=88, created_at=now - 60),
        Job(id="c" * 32, kind="download", name="Trip to Lisbon.zip", size=410_000_000, file_id="",
            state="running", done_bytes=96_000_000, done_chunks=5, total_chunks=20, created_at=now - 40,
            dest="C:\\Users\\Ana\\Downloads\\Trip to Lisbon.zip"),
        Job(id="d" * 32, kind="upload", name="Scans.pdf", size=24_000_000, file_id="e" * 32, state="queued",
            total_chunks=2, created_at=now - 20),
        Job(id="f" * 32, kind="upload", name="Old laptop backup.7z", size=5_200_000_000, file_id="0" * 32,
            state="failed", done_bytes=1_300_000_000, done_chunks=62, total_chunks=248, created_at=now - 3600,
            error="Discord didn't answer in time (gave up after 8 tries; press Retry to continue)"),
        Job(id="1" * 32, kind="download", name="Tax return 2025.pdf", size=180_000, file_id="2" * 32,
            state="done", done_bytes=180_000, done_chunks=1, total_chunks=1, created_at=now - 7200,
            dest="C:\\Users\\Ana\\Documents\\Tax return 2025.pdf"),
    ]
    for j in examples:
        tm._jobs[j.id] = j
    tm._rates["a" * 32] = deque([(mono - 20, 612_000_000 - 236_000_000), (mono, 612_000_000)])
    tm._rates["c" * 32] = deque([(mono - 10, 96_000_000 - 263_000_000 // 1), (mono, 96_000_000)])
    tm._rates["c" * 32] = deque([(mono - 10, 0), (mono, 96_000_000)])

    def frozen_public(job, real=tm._public):  # keep the example speeds steady for screenshots
        out = real(job)
        if job.state == "running":
            speed = {"a" * 32: 11.8e6, "c" * 32: 26.3e6}.get(job.id)
            if speed:
                out["speed"], out["eta"] = speed, (job.size - job.done_bytes) / speed
        return out

    tm._public = frozen_public


def main() -> None:
    import uvicorn

    from app.core.app_state import AppState
    from app.main import create_app
    from app.services.engine import FileEngine
    from app.services.encryption import Keyring
    from app.services.library import Library
    from app.services.manifest_store import ManifestStore
    from app.services.thumbnails import ThumbnailCache
    from app.storage import LocalStorageAdapter
    from shard_desktop import frontend_dir

    port = int(sys.argv[1]) if len(sys.argv) > 1 else 8765
    root = Path(tempfile.mkdtemp(prefix="shard-demo-"))

    def build(udir: Path):
        engine = FileEngine(LocalStorageAdapter(udir / "storage", 32 * 1024 * 1024), ManifestStore(udir / "manifests"),
                            20 * 1024 * 1024 - 28, udir / "staging", keyring=Keyring(udir / "keys"))
        lib = Library(engine, ThumbnailCache(udir / "thumbnails"))
        populate(lib)
        return lib

    state = AppState(root, None, build)
    state.user = None
    state._activate({"id": "123456789012345678", "username": "ana", "display_name": "Ana", "avatar": None})
    app = create_app(None, TOKEN, 10**10, frontend_dir=frontend_dir(), state=state)
    print(f"Open http://127.0.0.1:{port}/?t={TOKEN}", flush=True)
    uvicorn.run(app, host="127.0.0.1", port=port, log_level="warning")


if __name__ == "__main__":
    main()
