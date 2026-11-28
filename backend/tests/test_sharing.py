"""Share links: owner and recipient libraries against one fake Discord."""

from __future__ import annotations

import random

import pytest
from fastapi.testclient import TestClient

from app.main import create_app
from app.services.encryption import Keyring
from app.services.engine import FileEngine
from app.services.library import Library
from app.services.manifest_store import ManifestStore
from app.services.retry import RetryPolicy
from app.services.sharing import DAY, BadLinkError, SharingError, parse_link
from app.services.thumbnails import ThumbnailCache
from app.storage import LocalStorageAdapter
from app.storage.discord import VIEW_CHANNEL, DiscordAuthError, DiscordStorageAdapter
from app.storage.discord_links import LinkHost, WebhookClient
from tests.fake_discord import GUILD_ID, TOKEN, FakeDiscord

FAST = RetryPolicy(attempts=3, base_delay=0)
H = {"X-SharD-Token": "t" * 32}


def wire(lib: Library, fake: FakeDiscord, with_bot: bool = True) -> Library:
    if with_bot:
        lib.sharing.host_factory = lambda: (LinkHost(TOKEN, client=fake.api()), GUILD_ID)
    lib.sharing.webhook_factory = lambda wid, tok: WebhookClient(wid, tok, client=fake.api(), cdn_client=fake.cdn())
    return lib


@pytest.fixture
def fake() -> FakeDiscord:
    return FakeDiscord()


@pytest.fixture
def owner(fake, tmp_path) -> Library:
    root = tmp_path / "owner"
    store = fake.add_channel("shard-storage")
    adapter = DiscordStorageAdapter(TOKEN, store, 2000, client=fake.api(), cdn_client=fake.cdn())
    lib = Library(
        FileEngine(adapter, ManifestStore(root / "manifests"), 1000, root / "staging", retry=FAST,
                   read_adapters={"local": LocalStorageAdapter(root / "storage", 2000)},
                   keyring=Keyring(root / "keys")),
        ThumbnailCache(root / "thumbnails"),
    )
    yield wire(lib, fake)
    lib.close()


@pytest.fixture
def friend(fake, tmp_path) -> Library:
    root = tmp_path / "friend"
    lib = Library(
        FileEngine(LocalStorageAdapter(root / "storage", 2000), ManifestStore(root / "manifests"), 1000,
                   root / "staging", retry=FAST, keyring=Keyring(root / "keys")),
        ThumbnailCache(root / "thumbnails"),
    )
    yield wire(lib, fake, with_bot=False)
    lib.close()


def add(lib: Library, tmp_path, size=4500, name="holiday.mp4"):
    data = random.Random(size).randbytes(size)
    src = tmp_path / name
    src.write_bytes(data)
    return lib.add(src, name), data


def test_link_opens_previews_and_transfers_into_friends_library(owner, friend, fake, tmp_path):
    info, data = add(owner, tmp_path)
    share = owner.sharing.create(info.id)
    assert share["link"].startswith("shard://link/") and share["name"] == "holiday.mp4"
    assert share["expires_at"] - share["created_at"] == 30 * DAY

    # the link channel is private and holds only encrypted pieces + the bundle
    ch = fake.guild_channels[-1]
    assert ch["name"].startswith("shard-link-")
    ow = {o["id"]: o for o in ch["permission_overwrites"]}
    assert int(ow[GUILD_ID]["deny"]) & VIEW_CHANNEL
    assert len(fake.channels[ch["id"]]) == len(info_chunks := owner.engine.store.load(info.id).chunks) + 1
    for msg in fake.channels[ch["id"]]:
        blob = fake.blobs[msg["attachments"][0]["url"].removeprefix("https://cdn.discordapp.com")]
        assert data[:200] not in blob

    got = friend.sharing.open_link(share["link"])
    assert got["name"] == "holiday.mp4" and got["size"] == len(data) and not got["expired"]
    reader = friend.sharing.reader(got["id"])
    assert b"".join(reader.iter_range(1500, 3999)) == data[1500:4000]

    job = friend.sharing.save_to_library(got["id"])
    assert friend.transfers.wait_idle(10)
    assert friend.transfers.get(job["id"])["state"] == "done"
    mine = friend.get(job["file_id"])
    assert mine.name == "holiday.mp4" and mine.provider == "local"
    out = friend.restore_to(mine.id, tmp_path / "back.mp4")
    assert out.read_bytes() == data
    assert friend.sharing.received(got["id"])["saved_file_id"] == mine.id
    assert len(info_chunks) == 5

    # webhook calls never carry a bot token
    assert fake.webhook_seen_auth and set(fake.webhook_seen_auth) == {None}


def test_revoke_kills_link_but_not_the_transferred_copy(owner, friend, fake, tmp_path):
    info, data = add(owner, tmp_path, size=2500)
    share = owner.sharing.create(info.id)
    got = friend.sharing.open_link(share["link"])
    job = friend.sharing.save_to_library(got["id"])
    assert friend.transfers.wait_idle(10)
    channel = fake.guild_channels[-1]["id"]

    owner.sharing.revoke(share["id"])
    assert owner.sharing.list_shares() == []
    assert channel not in fake.channels and not fake.webhooks
    with pytest.raises(SharingError, match="revoked"):
        friend.sharing.open_link(share["link"])
    assert friend.restore_to(job["file_id"], tmp_path / "kept.bin").read_bytes() == data
    # owner's own file is untouched
    assert owner.restore_to(info.id, tmp_path / "own.bin").read_bytes() == data


def test_links_expire_after_30_days(owner, friend, tmp_path):
    info, _ = add(owner, tmp_path, size=1200)
    share = owner.sharing.create(info.id)
    friend.sharing.open_link(share["link"])
    later = share["created_at"] + 30 * DAY + 1
    friend.sharing.now = lambda: later
    with pytest.raises(SharingError, match="expired"):
        friend.sharing.open_link(share["link"])
    assert friend.sharing.list_received()[0]["expired"]

    assert owner.sharing.sweep() == 0  # not yet
    owner.sharing.now = lambda: later
    assert owner.sharing.sweep() == 1
    assert owner.sharing.list_shares() == []


def test_bad_links_are_rejected(owner, friend, tmp_path):
    with pytest.raises(BadLinkError):
        parse_link("https://example.com/whatever")
    info, _ = add(owner, tmp_path, size=100)
    link = owner.sharing.create(info.id)["link"]
    wrong = link[:-4] + ("AAAA" if not link.endswith("AAAA") else "BBBB")
    with pytest.raises(BadLinkError, match="key"):
        friend.sharing.open_link(wrong)


def test_bot_without_manage_webhooks_explains_and_cleans_up(owner, fake, tmp_path):
    info, _ = add(owner, tmp_path, size=100)
    fake.can_manage_webhooks = False
    before = len(fake.guild_channels)
    with pytest.raises(DiscordAuthError, match="Manage Webhooks"):
        owner.sharing.create(info.id)
    assert len(fake.guild_channels) == before


def test_sharing_needs_discord(friend, tmp_path):
    info, _ = add(friend, tmp_path, size=100)
    with pytest.raises(SharingError, match="Storage screen"):
        friend.sharing.create(info.id)


def test_share_routes(owner, friend, tmp_path):
    info, data = add(owner, tmp_path, size=2100, name="note.txt")
    oc = TestClient(create_app(owner, "t" * 32, 10**6))
    fc = TestClient(create_app(friend, "t" * 32, 10**6))
    assert oc.post(f"/api/files/{info.id}/share").status_code == 401
    r = oc.post(f"/api/files/{info.id}/share", headers=H)
    assert r.status_code == 201, r.text
    share = r.json()
    assert [s["id"] for s in oc.get("/api/shares", headers=H).json()] == [share["id"]]

    opened = fc.post("/api/links/open", json={"link": share["link"]}, headers=H)
    assert opened.status_code == 200, opened.text
    lid = opened.json()["id"]
    part = fc.get(f"/api/links/{lid}/stream", headers={**H, "Range": "bytes=10-19"})
    assert part.status_code == 206 and part.content == data[10:20]
    assert fc.post("/api/links/open", json={"link": "shard://link/nope-not-a-link"}, headers=H).status_code == 400

    assert oc.delete(f"/api/shares/{share['id']}", headers=H).status_code == 204
    assert oc.get("/api/shares", headers=H).json() == []
    gone = fc.get(f"/api/links/{lid}/stream", headers={**H, "Range": "bytes=2050-2059"})
    assert gone.status_code in (400, 502)
    assert fc.delete(f"/api/links/{lid}", headers=H).status_code == 204
    assert fc.get("/api/links", headers=H).json() == []


def test_expiry_days_can_be_chosen(owner, friend, tmp_path):
    info, _ = add(owner, tmp_path, size=300)
    share = owner.sharing.create(info.id, days=7)
    assert share["expires_at"] - share["created_at"] == 7 * DAY
    for bad in (0, 31):
        with pytest.raises(SharingError, match="1 to 30"):
            owner.sharing.create(info.id, days=bad)
    friend.sharing.now = lambda: share["created_at"] + 7 * DAY + 1
    with pytest.raises(SharingError, match="expired"):
        friend.sharing.open_link(share["link"])
    owner.sharing.now = lambda: share["created_at"] + 7 * DAY + 1
    assert owner.sharing.sweep() == 1

    oc = TestClient(create_app(owner, "t" * 32, 10**6))
    r = oc.post(f"/api/files/{info.id}/share", json={"days": 1}, headers=H)
    assert r.status_code == 201 and r.json()["expires_at"] - r.json()["created_at"] == DAY
    assert oc.post(f"/api/files/{info.id}/share", json={"days": 45}, headers=H).status_code == 422


def test_share_links_are_in_the_activity_log(owner, friend, fake, tmp_path):
    info, _ = add(owner, tmp_path, name="Trip photos.mp4")
    share = owner.sharing.create(info.id, days=7, password="correct horse")
    from app.services.activity import short_date

    owner_log = [e["text"] for e in owner.activity.query(categories={"sharing"})["entries"]]
    assert owner_log == [f"Shared 'Trip photos.mp4' with a password, expires {short_date(share['expires_at'])}"]
    friend.sharing.open_link(share["link"], "correct horse")
    friend.sharing.open_link(share["link"], "correct horse")  # opening again isn't logged twice
    assert [e["text"] for e in friend.activity.query()["entries"]] == ["Opened a shared link to 'Trip photos.mp4'"]
    owner.sharing.revoke(share["id"])
    assert owner.activity.query(types={"share_revoked"})["entries"][0]["text"] == "Turned off the link to 'Trip photos.mp4'"
