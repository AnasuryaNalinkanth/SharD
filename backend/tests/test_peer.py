"""Direct PC-to-PC transfers: crypto, STUN, the UDP stream, and two libraries
finding each other through a fake Discord, with Discord as the fallback."""

from __future__ import annotations

import os
import random
import socket
import threading
import time

import pytest
from cryptography.exceptions import InvalidTag
from fastapi.testclient import TestClient

from app.main import create_app
from app.peer import stun
from app.peer.crypto import BadSignal, Handshake, link_psk, open_signal, own_psk, seal_signal
from app.peer.service import PeerService, clean_candidates
from app.peer.signaling import PEER_CHANNEL_NAME, BotSignals, answered_content, split_content
from app.peer.transport import PeerError, PeerSocket
from app.services.encryption import Keyring, MasterKey
from app.services.engine import FileEngine
from app.services.library import Library
from app.services.manifest_store import ManifestStore
from app.services.retry import RetryPolicy
from app.services.thumbnails import ThumbnailCache
from app.storage import LocalStorageAdapter
from app.storage.discord import DiscordStorageAdapter
from app.storage.discord_links import LinkHost, WebhookClient
from tests.fake_discord import GUILD_ID, TOKEN, FakeDiscord

FAST = RetryPolicy(attempts=3, base_delay=0)
H = {"X-SharD-Token": "t" * 32}


def wait_until(cond, timeout=10.0, step=0.02):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        if cond():
            return True
        time.sleep(step)
    return False


# --- crypto -------------------------------------------------------------------------


def test_handshake_agrees_on_keys_and_rejects_a_wrong_psk():
    psk, cid = os.urandom(32), os.urandom(8)
    client, server = Handshake(psk, cid), Handshake(psk, cid)
    reply, s_send, s_recv = server.reply(client.hello())
    c_send, c_recv = client.finish(reply)
    assert (c_send, c_recv) == (s_recv, s_send) and c_send != c_recv

    impostor = Handshake(os.urandom(32), cid)  # doesn't know the PSK
    bad_reply, _, _ = impostor.reply(Handshake(psk, cid).hello())
    with pytest.raises(InvalidTag):
        Handshake(psk, cid).finish(bad_reply)
    fresh = Handshake(psk, cid)  # fresh ephemeral keys every time
    assert fresh.reply(client.hello())[1] != s_send


def test_signals_are_sealed_and_bound_to_their_key():
    psk = os.urandom(32)
    text = seal_signal(psk, {"t": "offer", "cands": [["1.2.3.4", 5]]})
    assert "1.2.3.4" not in text
    assert open_signal(psk, text)["cands"] == [["1.2.3.4", 5]]
    with pytest.raises(BadSignal):
        open_signal(os.urandom(32), text)
    with pytest.raises(BadSignal):
        open_signal(psk, "not base64!")


def test_own_and_link_keys_differ_and_are_stable():
    master = MasterKey.generate()
    assert own_psk(master) == own_psk(MasterKey(master._raw)) != master._raw
    k = os.urandom(32)
    assert link_psk(k, "a" * 32) != link_psk(k, "b" * 32)


def test_note_format_round_trip():
    content = "shardp1:OFFER"
    assert split_content(content) == ("OFFER", None)
    answered = answered_content(content, "ANSWER")
    assert split_content(answered) == ("OFFER", "ANSWER")
    assert split_content(answered_content(answered, "NEW")) == ("OFFER", "NEW")
    assert split_content("hello") is None and split_content(None) is None


def test_candidates_from_the_network_are_checked():
    raw = [["10.0.0.2", 5000], ["not-an-ip", 1], ["10.0.0.2", 5000], ["1.2.3.4", 0], ["8.8.8.8", "53"], "x"]
    assert clean_candidates(raw) == [("10.0.0.2", 5000), ("8.8.8.8", 53)]
    assert clean_candidates({"a": 1}) == []


# --- STUN -----------------------------------------------------------------------------


def test_stun_parses_answers_and_finds_the_public_address():
    txid = stun.new_transaction()
    assert stun.parse_response(stun.success(txid, ("203.0.113.7", 40000))) == (txid, ("203.0.113.7", 40000))
    assert stun.parse_response(b"\x00" * 10) is None

    server = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    server.bind(("127.0.0.1", 0))

    def answer():
        data, addr = server.recvfrom(2048)
        server.sendto(stun.success(data[8:20], ("198.51.100.9", 61000)), addr)

    threading.Thread(target=answer, daemon=True).start()
    node = PeerSocket("127.0.0.1")
    try:
        assert node.public_addresses([("127.0.0.1", server.getsockname()[1])], timeout=3) == [("198.51.100.9", 61000)]
    finally:
        node.close()
        server.close()


# --- transport ---------------------------------------------------------------------------


def _pair(loss=None):
    return PeerSocket("127.0.0.1", loss=loss), PeerSocket("127.0.0.1", loss=loss)


@pytest.mark.parametrize("loss", [0.0, 0.03])
def test_stream_delivers_everything_in_order_even_with_packet_loss(loss):
    rnd = random.Random(7)
    a, b = _pair((lambda d, addr: rnd.random() < loss) if loss else None)
    psk, cid = os.urandom(32), os.urandom(8)
    data = random.Random(1).randbytes(1_500_000)
    try:
        b.expect(cid, psk, lambda conn: conn.send(data))
        b.punch(cid, [("127.0.0.1", a.port)])
        # the first address is dead: the one that answers wins
        conn = a.connect(cid, psk, [("127.0.0.1", 9), ("127.0.0.1", b.port)], timeout=5)
        assert conn.recv_exact(len(data), timeout=60) == data
    finally:
        a.close()
        b.close()


def test_connect_fails_fast_without_the_psk():
    a, b = _pair()
    cid = os.urandom(8)
    try:
        b.expect(cid, os.urandom(32), lambda conn: None)
        with pytest.raises(PeerError):
            a.connect(cid, os.urandom(32), [("127.0.0.1", b.port)], timeout=1)
        assert not b._conns or not list(b._conns.values())[0].confirmed
    finally:
        a.close()
        b.close()


def test_unexpected_hello_gets_no_answer():
    a, b = _pair()
    try:
        with pytest.raises(PeerError):
            a.connect(os.urandom(8), os.urandom(32), [("127.0.0.1", b.port)], timeout=0.8)
        assert not b._conns
    finally:
        a.close()
        b.close()


# --- two libraries through a fake Discord -------------------------------------------------


def make_lib(root, fake, store_channel, key: MasterKey | None = None) -> Library:
    keyring = Keyring(root / "keys")
    if key is not None:
        keyring.add(key)
        keyring.set_primary(key.key_id)
    adapter = DiscordStorageAdapter(TOKEN, store_channel, 2000, client=fake.api(), cdn_client=fake.cdn())
    lib = Library(
        FileEngine(adapter, ManifestStore(root / "manifests"), 1000, root / "staging", retry=FAST,
                   read_adapters={"local": LocalStorageAdapter(root / "storage", 2000)}, keyring=keyring),
        ThumbnailCache(root / "thumbnails"),
    )
    lib.sharing.host_factory = lambda: (LinkHost(TOKEN, client=fake.api()), GUILD_ID)
    lib.sharing.webhook_factory = lambda wid, tok: WebhookClient(wid, tok, client=fake.api(), cdn_client=fake.cdn())
    p = lib.peer
    p.host, p.stun_servers, p.answer_wait, p.poll_answer_every = "127.0.0.1", (), 5.0, 0.05
    p.bot_factory = lambda: BotSignals(TOKEN, GUILD_ID, client=fake.api())
    p.hook_factory = lambda wid, tok: WebhookClient(wid, tok, client=fake.api(), cdn_client=fake.cdn())
    return lib


@pytest.fixture
def fake():
    return FakeDiscord()


@pytest.fixture
def pcs(fake, tmp_path):
    """Two of the same user's PCs: same bot, same storage channel, same master key."""
    store = fake.add_channel("shard-storage")
    key = MasterKey.generate()
    one = make_lib(tmp_path / "pc1", fake, store, key)
    two = make_lib(tmp_path / "pc2", fake, store, key)
    yield one, two
    one.close()
    two.close()


def add_file(lib, tmp_path, size=7500, name="video.mp4"):
    data = random.Random(size).randbytes(size)
    src = tmp_path / name
    src.write_bytes(data)
    return lib.add(src, name), data, src


def serve_in_background(lib, stop):
    def loop():
        while not stop.is_set():
            try:
                lib.peer.poll_once()
            except Exception:
                pass
            time.sleep(0.05)

    threading.Thread(target=loop, daemon=True).start()


def test_own_pcs_link_up_and_pieces_come_directly(pcs, fake, tmp_path):
    one, two = pcs
    info, data, src = add_file(one, tmp_path)
    one.peer.seeds.add(info.id, src)  # PC 1 has the file on disk
    manifest = one.engine.store.load(info.id)
    two.engine.store.save(info.id, manifest)  # PC 2 learned of it from the file list backup

    stop = threading.Event()
    serve_in_background(one, stop)
    try:
        source = two.peer.own_source(info.id, manifest)
        assert source is not None
        assert source.fetch(manifest.chunks[0]) is None  # first ask: starts finding a peer, Discord meanwhile
        assert wait_until(lambda: ("own",) in two.peer._links), two.peer.last_error
        piece = source.fetch(manifest.chunks[1])
        assert piece == data[1000:2000]
        assert source.pieces == 1 and source.peer_name == one.peer.device_name

        # a whole download uses the link and comes out identical
        out = tmp_path / "out.mp4"
        two.restore_to(info.id, out)
        assert out.read_bytes() == data
        assert one.peer.stats["sent_bytes"] >= 1000

        # the note is gone from #shard-peers, and what was there was sealed
        peer_ch = next(c["id"] for c in fake.guild_channels if c["name"] == PEER_CHANNEL_NAME)
        assert fake.channels[peer_ch] == []
        assert int(next(c for c in fake.guild_channels if c["id"] == peer_ch)["permission_overwrites"][0]["deny"])
    finally:
        stop.set()


def test_download_job_reports_direct_bytes_and_seeds_the_copy(pcs, fake, tmp_path):
    one, two = pcs
    info, data, src = add_file(one, tmp_path, size=12_000)
    one.peer.seeds.add(info.id, src)
    manifest = one.engine.store.load(info.id)
    two.engine.store.save(info.id, manifest)
    stop = threading.Event()
    serve_in_background(one, stop)
    try:
        warm = two.peer.own_source(info.id, manifest)
        warm.fetch(manifest.chunks[0])
        assert wait_until(lambda: ("own",) in two.peer._links), two.peer.last_error
        dest = tmp_path / "dl" / "video.mp4"
        two.transfers.start()
        job = two.transfers.download(info.id, dest)
        assert wait_until(lambda: two.transfers.get(job["id"])["state"] == "done", 20)
        done = two.transfers.get(job["id"])
        assert dest.read_bytes() == data
        assert done["direct_bytes"] > 0 and done["direct_from"] == one.peer.device_name
        assert two.peer.seeds.path_for(info.id) == dest  # PC 2 can now serve it too
    finally:
        stop.set()


def test_no_other_pc_means_plain_discord_download(pcs, fake, tmp_path):
    one, two = pcs
    info, data, _ = add_file(one, tmp_path)
    manifest = one.engine.store.load(info.id)
    two.engine.store.save(info.id, manifest)
    two.peer.answer_wait = 0.3
    source = two.peer.own_source(info.id, manifest)
    assert source.fetch(manifest.chunks[0]) is None
    assert wait_until(lambda: not two.peer._connecting)
    assert "answered" in two.peer.last_error and ("own",) not in two.peer._links
    assert source.fetch(manifest.chunks[0]) is None  # doesn't ask again right away
    out = tmp_path / "out.bin"
    two.restore_to(info.id, out)
    assert out.read_bytes() == data


def test_pc_without_the_file_stays_quiet_and_changed_copies_are_not_served(pcs, fake, tmp_path):
    one, two = pcs
    info, data, src = add_file(one, tmp_path)
    manifest = one.engine.store.load(info.id)
    two.engine.store.save(info.id, manifest)
    two.peer.answer_wait = 1.0
    stop = threading.Event()
    serve_in_background(one, stop)  # PC 1 has no local copy recorded
    try:
        two.peer.own_source(info.id, manifest).fetch(manifest.chunks[0])
        assert wait_until(lambda: not two.peer._connecting, 5)
        assert ("own",) not in two.peer._links
    finally:
        stop.set()
    one.peer.seeds.add(info.id, src)
    assert one.peer.seeds.path_for(info.id) == src
    src.write_bytes(b"x" * len(data))  # edited since: same size, new modification time
    os.utime(src, ns=(time.time_ns(), time.time_ns() + 5_000_000_000))
    assert one.peer.seeds.path_for(info.id) is None


def test_bad_piece_from_a_peer_drops_the_link(pcs, fake, tmp_path):
    one, two = pcs
    info, data, src = add_file(one, tmp_path)
    one.peer.seeds.add(info.id, src)
    manifest = one.engine.store.load(info.id)
    two.engine.store.save(info.id, manifest)
    stop = threading.Event()
    serve_in_background(one, stop)
    try:
        source = two.peer.own_source(info.id, manifest)
        source.fetch(manifest.chunks[0])
        assert wait_until(lambda: ("own",) in two.peer._links)
        link = two.peer._links[("own",)]
        link.request_piece = lambda *a, **k: b"\0" * 1000  # a peer sending the wrong bytes
        assert source.fetch(manifest.chunks[1]) is None
        assert ("own",) not in two.peer._links and link.conn.closed
    finally:
        stop.set()


def test_serving_scope_is_enforced(pcs, fake, tmp_path):
    one, _ = pcs
    info, data, src = add_file(one, tmp_path)
    one.peer.seeds.add(info.id, src)
    c = one.engine.store.load(info.id).chunks[0]
    req = {"want": {"file": info.id}, "offset": c.offset, "length": c.length, "sha256": c.sha256}
    assert one.peer._read_piece(("own",), req) == data[:1000]
    assert one.peer._read_piece(("link", "a" * 32), req) is None  # a link holder can't ask for other files
    assert one.peer._read_piece(("own",), {**req, "sha256": "0" * 64}) is None
    assert one.peer._read_piece(("own",), {**req, "length": 10**9}) is None


def test_turned_off_means_no_offers(pcs, fake, tmp_path):
    one, two = pcs
    info, _, _ = add_file(one, tmp_path)
    manifest = one.engine.store.load(info.id)
    two.peer.configure(own=False)
    assert two.peer.own_source(info.id, manifest) is None
    assert one.peer.configure(links=False)["links"] is False
    assert PeerService(one, one.peer.root).own_enabled  # PC 1's own setting unchanged
    assert PeerService(two, two.peer.root).own_enabled is False  # saved


def test_share_recipient_pulls_from_the_sharers_pc(fake, tmp_path):
    store = fake.add_channel("shard-storage")
    owner = make_lib(tmp_path / "owner", fake, store)
    friend_root = tmp_path / "friend"
    friend = Library(
        FileEngine(LocalStorageAdapter(friend_root / "storage", 2000), ManifestStore(friend_root / "manifests"),
                   1000, friend_root / "staging", retry=FAST, keyring=Keyring(friend_root / "keys")),
        ThumbnailCache(friend_root / "thumbnails"),
    )
    friend.sharing.webhook_factory = lambda wid, tok: WebhookClient(wid, tok, client=fake.api(), cdn_client=fake.cdn())
    fp = friend.peer
    fp.host, fp.stun_servers, fp.answer_wait, fp.poll_answer_every = "127.0.0.1", (), 5.0, 0.05
    fp.bot_factory = lambda: None  # the friend has no bot at all
    fp.hook_factory = lambda wid, tok: WebhookClient(wid, tok, client=fake.api(), cdn_client=fake.cdn())
    stop = threading.Event()
    try:
        info, data, src = add_file(owner, tmp_path, size=6000)
        owner.peer.seeds.add(info.id, src)
        share = owner.sharing.create(info.id, password="correct horse 1")
        rec = next(iter(owner.sharing._shares().values()))
        assert "key" not in rec and rec["peer_key"]  # only the derived peer key is kept
        got = friend.sharing.open_link(share["link"], password="correct horse 1")
        rid = got["id"]
        manifest, _ = friend.sharing._manifest(rid, 0)
        serve_in_background(owner, stop)
        source = friend.peer.link_source(rid, 0, friend.sharing._received()[rid]["link"])
        assert source.fetch(manifest.chunks[0]) is None
        assert wait_until(lambda: ("link", rid) in friend.peer._links), friend.peer.last_error
        assert source.fetch(manifest.chunks[2]) == data[2000:3000]

        job = friend.sharing.save_to_library(rid)  # uses the link too, verified the same way
        assert job["name"] == "video.mp4"
        assert owner.peer.stats["sent_bytes"] >= 2000
        # the knock note was deleted from the link channel
        ch = rec["channel_id"]
        assert all(not (m.get("content") or "").startswith("shardp1:") for m in fake.channels[ch])
    finally:
        stop.set()
        owner.close()
        friend.close()


def test_peer_api(pcs, tmp_path):
    one, _ = pcs
    client = TestClient(create_app(one, "t" * 32, 10_000_000))
    got = client.get("/api/peer", headers=H).json()
    assert got["own"] and got["links"] and got["available"] and got["device_name"]
    got = client.put("/api/peer", json={"links": False}, headers=H).json()
    assert got["own"] is True and got["links"] is False
    assert any(e["type"] == "peer_settings" for e in one.activity.entries())
