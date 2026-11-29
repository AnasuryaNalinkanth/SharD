"""Python half of the Rust <-> Python compatibility tests.

    python python_side.py make <dir>      build a library with the Python engine
    python python_side.py verify <dir>    check a library the Rust build made
    python python_side.py peer            serve one direct-transfer piece (prints JSON, waits)

Run with the backend on sys.path (the Rust test does that).
"""

from __future__ import annotations

import base64
import json
import os
import random
import sys
import time
from pathlib import Path

os.environ.setdefault("CHUNK_SIZE_BYTES", "1000")
os.environ.setdefault("LOCAL_OBJECT_LIMIT_BYTES", "2000")


def fake_discord(root: Path):
    """Local storage that calls itself "discord", so files get index backups."""
    from app.storage.base import ProviderCapabilities
    from app.storage.local import LocalStorageAdapter

    a = LocalStorageAdapter(root / "fakediscord", max_object_bytes=2000)
    a._caps = ProviderCapabilities("discord", 2000, can_list=True)
    return a


def make(root: Path) -> None:
    from app.core.config import Settings
    from app.core.user_config import UserConfig
    from app.services.backup import CatalogBackup
    from app.services.engine import FileEngine
    from app.services.library import Library
    from app.services.thumbnails import ThumbnailCache
    from app.services.link_keys import lock_for_person, lock_with_password, my_id, parse_id
    from app.services.sharing import make_link, seal_bundle
    from app.peer.crypto import link_psk, own_psk, seal_signal
    from app.storage.local import LocalStorageAdapter

    user = root / "users" / "123456789012345678"
    user.mkdir(parents=True)
    settings = UserConfig().settings_for(Settings.from_env(), user)
    engine = FileEngine.from_settings(settings)
    lib = Library(engine, ThumbnailCache(user / "thumbnails"))
    lib.use_primary_adapter(fake_discord(root))
    # a stand-in for #shard-index
    index = LocalStorageAdapter(root / "index", max_object_bytes=8 * 1024 * 1024)
    lib.backup = CatalogBackup(index, engine.store, lib.thumbs, engine.keyring, user / "catalog_refs.json",
                               folders=lib.folders, albums=lib.albums, activity=lib.activity)

    src = root / "src"
    src.mkdir()
    expect = {"files": {}}
    rnd = random.Random(7)
    sizes = {"empty.bin": 0, "one.txt": 1, "exact.bin": 1000, "multi.bin": 4321, "Photo é.png": None}
    folder = lib.create_folder("Trip", "")["id"]
    sub = lib.create_folder("Day 1", folder)["id"]
    for name, size in sizes.items():
        p = src / name
        if size is None:
            from PIL import Image
            Image.new("RGB", (64, 40), (200, 30, 90)).save(p)
        else:
            p.write_bytes(rnd.randbytes(size))
        info = lib.add(p, name, sub if name == "multi.bin" else "")
        expect["files"][info.id] = {"name": name, "sha256": info.sha256, "size": info.size,
                                    "has_thumbnail": info.has_thumbnail, "folder": info.folder_id}
    # a second upload of the same name becomes a version
    p = src / "one.txt"
    p.write_bytes(b"Z")
    newer = lib.add(p, "one.txt")
    expect["files"][newer.id] = {"name": "one.txt", "sha256": newer.sha256, "size": 1, "has_thumbnail": False, "folder": ""}
    expect["current_one"] = newer.id
    trashed = next(fid for fid, f in expect["files"].items() if f["name"] == "exact.bin")
    lib.trash(trashed)
    expect["trashed"] = trashed
    album = lib.create_album("Best", [next(fid for fid, f in expect["files"].items() if f["name"] == "Photo é.png")])
    expect["album"] = album["id"]
    expect["folders"] = {"Trip": folder, "Day 1": sub}
    lib.record("upload", "Uploaded 'x' from Python", files=[])
    lib.record("share_created", "Python made a link", share_id="0" * 32)
    lib.backup.sync()
    lib.backup.backup_table("__activity__")
    for fid in expect["files"]:
        lib.backup.backup(fid)

    master = engine.keyring.primary
    expect["recovery_key"] = master.recovery_key()
    expect["key_id"] = master.key_id
    # share-link fragments and peer keys, made with known inputs
    link_key = bytes(range(32))
    expect["link_key"] = link_key.hex()
    expect["password_fragment"] = lock_with_password(link_key, "correct horse battery")
    recipient_pub, _ = parse_id(my_id(master, "Me"))
    expect["person_fragment"] = lock_for_person(link_key, recipient_pub)
    expect["my_id"] = my_id(master, "Me")
    share_id = "a" * 32
    bundle = {"v": 2, "share_id": share_id, "title": "t", "files": [{"name": "n", "path": "n", "uid": share_id, "size": 0,
              "sha256": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855", "chunk_size": 1000, "chunks": [],
              "mime": "text/plain", "thumbnail": None}], "from": "Py", "to": "", "created_at": 1.0, "expires_at": 4e9}
    expect["bundle"] = base64.b64encode(seal_bundle(link_key, bundle)).decode()
    expect["link"] = make_link("123456789", "tok_" + "x" * 60, "987654321", link_key)
    expect["own_psk"] = own_psk(master).hex()
    expect["link_psk"] = link_psk(link_key, share_id).hex()
    expect["signal"] = seal_signal(own_psk(master), {"t": "offer", "v": 1, "conn": "00" * 8})
    (root / "expect.json").write_text(json.dumps(expect, indent=1), encoding="utf-8")


def verify(root: Path) -> None:
    """Open a library the Rust build wrote and rebuild every file with Python."""
    from app.core.config import Settings
    from app.core.user_config import UserConfig
    from app.services.engine import FileEngine
    from app.services.library import Library
    from app.services.thumbnails import ThumbnailCache
    from app.services.activity import ActivityLog
    from app.services.backup import CatalogBackup
    from app.services.manifest_store import ManifestStore
    from app.services.encryption import Keyring, MasterKey
    from app.services.link_keys import unlock
    from app.services.sharing import open_bundle
    from app.peer.crypto import open_signal
    from app.storage.local import LocalStorageAdapter

    expect = json.loads((root / "expect.json").read_text(encoding="utf-8"))
    user = root / "users" / "123456789012345678"
    settings = UserConfig.load(user / "config.json").settings_for(Settings.from_env(), user)
    engine = FileEngine.from_settings(settings)
    lib = Library(engine, ThumbnailCache(user / "thumbnails"))
    lib.use_primary_adapter(fake_discord(root))
    seen = {i.id: i for i in lib.search()} | {i.id: i for i in lib.search(trash=True)}
    for fid, f in expect["files"].items():
        out = root / "py-restored" / fid
        out.parent.mkdir(exist_ok=True)
        engine.restore_file(fid, out, overwrite=True)
        data = out.read_bytes()
        import hashlib
        assert hashlib.sha256(data).hexdigest() == f["sha256"], fid
        assert len(data) == f["size"]
    assert set(expect["listed"]) == set(seen), (sorted(expect["listed"]), sorted(seen))
    assert lib.folders.export(), "folders"
    entries = lib.activity.entries()
    assert any(e["text"] == "Rust wrote this" for e in entries), [e["text"] for e in entries]
    # the index backup the Rust build wrote restores into an empty Python library
    fresh = root / "py-fresh"
    kr = Keyring(fresh / "keys")
    kr.add(MasterKey.from_recovery_key(expect["recovery_key"]))
    store = ManifestStore(fresh / "manifests")
    from app.services.folders import FolderStore
    from app.services.albums import AlbumStore
    cat = CatalogBackup(LocalStorageAdapter(root / "index", 8 * 1024 * 1024), store, ThumbnailCache(fresh / "thumbs"), kr,
                        fresh / "refs.json", folders=FolderStore(fresh / "folders.json"), albums=AlbumStore(fresh / "albums.json"),
                        activity=ActivityLog(fresh / "activity", lambda: kr))
    report = cat.restore()
    assert report.restored == len(expect["indexed"]), report
    assert report.folders >= 1 and report.activity >= 1, report
    # Rust-made link fragments, bundle and signal open in Python
    key = bytes.fromhex(expect["link_key"])
    assert unlock(expect["password_fragment"], "correct horse battery") == key
    assert unlock(expect["person_fragment"], None, kr.all()) == key
    assert open_bundle(key, base64.b64decode(expect["bundle"]))["share_id"] == "b" * 32
    assert open_signal(bytes.fromhex(expect["own_psk"]), expect["signal"])["t"] == "answer"
    print("python verify ok", len(expect["files"]), "files")


def peer() -> None:
    """Serve one file over a direct-transfer link; the Rust test connects."""
    import hashlib
    import threading
    from app.peer import protocol
    from app.peer.transport import PeerSocket

    data = random.Random(3).randbytes(250_000)
    psk = os.urandom(32)
    conn_id = os.urandom(8)
    node = PeerSocket("127.0.0.1")
    done = threading.Event()

    def read_piece(ctx, req):
        off, n = int(req["offset"]), int(req["length"])
        piece = data[off:off + n]
        return piece if hashlib.sha256(piece).hexdigest() == req["sha256"] else None

    def on_conn(conn):
        protocol.serve(conn, read_piece, name="python-pc")
        done.set()

    node.expect(conn_id, psk, on_conn, ttl=60)
    print(json.dumps({"port": node.port, "psk": psk.hex(), "conn": conn_id.hex(),
                      "sha256": hashlib.sha256(data).hexdigest(), "size": len(data)}), flush=True)
    done.wait(60)
    node.close()


if __name__ == "__main__":
    cmd = sys.argv[1]
    if cmd == "make":
        make(Path(sys.argv[2]))
    elif cmd == "verify":
        verify(Path(sys.argv[2]))
    else:
        peer()
