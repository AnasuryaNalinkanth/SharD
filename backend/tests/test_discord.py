"""Discord adapter and setup routes against an in-memory fake Discord API."""

from __future__ import annotations

import pytest
from fastapi.testclient import TestClient

from app.api.settings import build_settings_router
from app.core.user_config import UserConfig
from app.main import create_app
from app.services.encryption import Keyring
from app.services.engine import FileEngine
from app.services.library import Library
from app.services.manifest_store import ManifestStore
from app.services.reconcile import find_orphans
from app.services.retry import RetryPolicy
from app.services.thumbnails import ThumbnailCache
from app.storage import LocalStorageAdapter, ObjectNotFoundError, ObjectTooLargeError, StorageError
from app.storage.discord import BOT_PERMISSIONS, CHANNEL_BOT_ALLOW, VIEW_CHANNEL, DiscordAuthError, DiscordSetup, DiscordStorageAdapter
from tests.fake_discord import BOT_ID, GUILD_ID, TOKEN, FakeDiscord

FAST = RetryPolicy(attempts=3, base_delay=0)


@pytest.fixture
def fake() -> FakeDiscord:
    return FakeDiscord()


@pytest.fixture
def channel(fake) -> str:
    return fake.add_channel("shard-storage")


def make(fake, channel, cap=2000, token=TOKEN) -> DiscordStorageAdapter:
    return DiscordStorageAdapter(token, channel, cap, client=fake.api(), cdn_client=fake.cdn())


def test_put_get_delete_roundtrip(fake, channel):
    a = make(fake, channel)
    ref = a.put(b"hello shard")
    assert ref.startswith(f"{channel}:")
    assert a.get(ref) == b"hello shard"
    a.delete(ref)
    with pytest.raises(ObjectNotFoundError):
        a.get(ref)
    a.delete(ref)  # idempotent


def test_token_never_sent_to_cdn_and_never_in_repr(fake, channel):
    a = make(fake, channel)
    a.get(a.put(b"x"))
    assert fake.cdn_seen_auth == [None]
    assert TOKEN not in repr(a)


def test_cap_enforced_before_upload(fake, channel):
    a = make(fake, channel, cap=100)
    with pytest.raises(ObjectTooLargeError):
        a.put(b"x" * 101)
    assert not any(c.startswith("POST") for c in fake.calls)


def test_rate_limit_is_waited_out(fake, channel):
    a = make(fake, channel)
    fake.fail_next = [429, 429]
    ref = a.put(b"abc")
    assert a.get(ref) == b"abc"


def test_server_errors_are_transient_and_retried_by_engine(fake, channel, tmp_path, make_file):
    a = make(fake, channel)
    engine = FileEngine(a, ManifestStore(tmp_path / "m"), 1000, tmp_path / "st", retry=FAST)
    fake.fail_next = [502]
    src = make_file(2500)
    fid, m = engine.store_file(src)
    assert m.provider == "discord" and len(m.chunks) == 3
    out = engine.restore_file(fid, tmp_path / "out.bin")
    assert out.read_bytes() == src.read_bytes()


def test_bad_token_is_a_clear_permanent_error(fake, channel):
    a = make(fake, channel, token="WRONG.token-value-xxxxxxxxxxxxxxxx")
    with pytest.raises(DiscordAuthError):
        a.put(b"x")
    assert not a.health_check()


def test_deleted_message_reported_missing_by_scan(fake, channel, tmp_path, make_file):
    a = make(fake, channel)
    engine = FileEngine(a, ManifestStore(tmp_path / "m"), 1000, tmp_path / "st", retry=FAST)
    fid, m = engine.store_file(make_file(3500))
    a.delete(m.chunks[2].storage_ref)  # someone deleted a message in Discord
    assert engine.check_file(fid).missing == [2]


def test_corrupted_attachment_detected(fake, channel, tmp_path, make_file):
    a = make(fake, channel)
    engine = FileEngine(a, ManifestStore(tmp_path / "m"), 1000, tmp_path / "st", retry=FAST)
    fid, m = engine.store_file(make_file(2000))
    key = next(iter(fake.blobs))
    fake.blobs[key] = b"\x00" + fake.blobs[key][1:]
    assert not engine.check_file(fid).ok


@pytest.mark.parametrize("ref", ["../x", "1:2:3", "abc:1", "", None])
def test_bad_refs_rejected(fake, channel, ref):
    with pytest.raises(StorageError):
        make(fake, channel).get(ref)


def test_list_refs_only_own_chunk_messages_with_paging(fake, channel):
    a = make(fake, channel)
    refs = {a.put(b"%d" % i) for i in range(205)}
    fake.channels[channel].append({"id": "99999999", "author": {"id": "42"}, "attachments": []})
    assert set(a.list_refs()) == refs


def test_remote_reconcile_is_opt_in(fake, channel, tmp_path, make_file):
    a = make(fake, channel)
    store = ManifestStore(tmp_path / "m")
    engine = FileEngine(a, store, 1000, tmp_path / "st", retry=FAST,
                        read_adapters={"local": LocalStorageAdapter(tmp_path / "s", 2000)})
    a.put(b"orphan from another install")
    engine.store_file(make_file(1500))
    assert engine.reconcile().orphans_removed == 0  # remote untouched by default
    assert len(find_orphans(a, store)) == 1
    assert engine.reconcile(include_remote=True).orphans_removed == 1


def test_files_on_old_provider_still_readable_after_switch(fake, channel, tmp_path, make_file):
    local = LocalStorageAdapter(tmp_path / "s", 2000)
    lib = Library(FileEngine(local, ManifestStore(tmp_path / "m"), 1000, tmp_path / "st", retry=FAST),
                  ThumbnailCache(tmp_path / "t"))
    old = lib.add(make_file(1200, name="old.bin"), "old.bin")
    lib.use_primary_adapter(make(fake, channel))
    new = lib.add(make_file(1300, name="new.bin"), "new.bin")
    assert (old.provider, new.provider) == ("local", "discord")
    for info in (old, new):
        out = lib.restore_to(info.id, tmp_path / f"r-{info.name}")
        assert out.stat().st_size == info.size
        lib.delete(info.id)
    assert fake.channels[channel] == []


# --- setup ---------------------------------------------------------------------


def test_setup_describe_gives_invite_link_and_servers(fake):
    d = DiscordSetup(TOKEN, client=fake.api()).describe()
    assert d["servers"] == [{"id": GUILD_ID, "name": "SharD"}]
    assert f"client_id=1111" in d["invite_url"] and f"permissions={BOT_PERMISSIONS}" in d["invite_url"]
    assert d["invite_url"].startswith("https://discord.com/oauth2/authorize")


def test_setup_creates_channel_once(fake):
    s = DiscordSetup(TOKEN, client=fake.api())
    first = s.ensure_storage_channel(GUILD_ID)
    second = s.ensure_storage_channel(GUILD_ID)
    assert first["created"] and not second["created"] and first["id"] == second["id"]


def test_setup_new_channel_is_private_to_the_bot(fake):
    ch = DiscordSetup(TOKEN, client=fake.api()).ensure_storage_channel(GUILD_ID)
    assert ch["private"]
    ows = {o["id"]: o for o in fake.guild_channels[-1]["permission_overwrites"]}
    assert int(ows[GUILD_ID]["deny"]) & VIEW_CHANNEL and ows[GUILD_ID]["type"] == 0
    assert int(ows[BOT_ID]["allow"]) & VIEW_CHANNEL and ows[BOT_ID]["type"] == 1
    assert int(ows[BOT_ID]["allow"]) == CHANNEL_BOT_ALLOW


def test_setup_reports_existing_public_channel(fake):
    fake.add_channel("shard-storage")
    ch = DiscordSetup(TOKEN, client=fake.api()).ensure_storage_channel(GUILD_ID)
    assert not ch["created"] and not ch["private"]
    fake.add_channel("shard-index", [{"id": GUILD_ID, "type": 0, "allow": "0", "deny": str(VIEW_CHANNEL)}])
    assert DiscordSetup(TOKEN, client=fake.api()).ensure_storage_channel(GUILD_ID, "shard-index")["private"]


def test_setup_without_manage_channels_explains(fake):
    fake.can_manage_channels = False
    with pytest.raises(DiscordAuthError, match="Manage Channels"):
        DiscordSetup(TOKEN, client=fake.api()).ensure_storage_channel(GUILD_ID)


# --- settings API ----------------------------------------------------------------

H = {"X-SharD-Token": "t" * 32}


@pytest.fixture
def app_client(fake, tmp_path):
    lib = Library(
        FileEngine(LocalStorageAdapter(tmp_path / "s", 20_000_000), ManifestStore(tmp_path / "m"),
                   1000, tmp_path / "st", retry=FAST, keyring=Keyring(tmp_path / "keys")),
        ThumbnailCache(tmp_path / "t"),
    )
    app = create_app(lib, "t" * 32, 10**6)
    app.include_router(build_settings_router(
        lib, tmp_path / "config.json",
        make_setup=lambda tok: DiscordSetup(tok, client=fake.api()),
        make_adapter=lambda tok, ch: DiscordStorageAdapter(tok, ch, client=fake.api(), cdn_client=fake.cdn()),
    ))
    return TestClient(app), lib, tmp_path / "config.json"


def test_connect_flow_switches_uploads_to_discord(app_client, fake):
    client, lib, cfg_path = app_client
    assert client.get("/api/settings/storage", headers=H).json()["provider"] == "local"

    v = client.post("/api/settings/discord/verify", json={"bot_token": TOKEN}, headers=H).json()
    assert v["servers"][0]["id"] == GUILD_ID

    r = client.post("/api/settings/discord/connect", headers=H,
                    json={"bot_token": f"Bot {TOKEN}", "server_id": GUILD_ID, "server_name": "SharD"})
    assert r.status_code == 200, r.text
    body = r.json()
    assert body["provider"] == "discord" and body["channel_name"] == "shard-storage"
    assert body["not_private"] == []  # both channels were just made private
    assert "bot_token" not in body and TOKEN not in r.text
    assert UserConfig.load(cfg_path).discord_bot_token == TOKEN

    probe_channel = body["channel_id"]
    assert fake.channels[probe_channel] == []  # test upload cleaned up

    up = client.post("/api/files?name=a.bin", content=b"z" * 2500, headers=H).json()
    assert up["provider"] == "discord" and len(fake.channels[probe_channel]) == 3
    assert client.get(f"/api/files/{up['id']}/content", headers=H).content == b"z" * 2500

    assert client.post("/api/settings/storage/local", headers=H).json()["provider"] == "local"
    assert client.get(f"/api/files/{up['id']}/content", headers=H).content == b"z" * 2500


def test_connect_with_bad_token_changes_nothing(app_client):
    client, lib, cfg_path = app_client
    r = client.post("/api/settings/discord/connect", headers=H,
                    json={"bot_token": "WRONG.token-value-xxxxxxxxxxxx", "server_id": GUILD_ID})
    assert r.status_code == 400
    assert not cfg_path.exists() and lib.engine.adapter.capabilities.name == "local"


def test_settings_routes_need_app_token(app_client):
    client, _, _ = app_client
    assert client.get("/api/settings/storage").status_code == 401


def test_incomplete_config_falls_back_to_local(monkeypatch):
    for k in ("STORAGE_PROVIDER", "DISCORD_BOT_TOKEN", "DISCORD_STORAGE_CHANNEL_ID"):
        monkeypatch.delenv(k, raising=False)
    UserConfig(storage_provider="discord", discord_bot_token="x" * 30).apply_to_env()
    import os

    assert os.environ["STORAGE_PROVIDER"] == "local"


def test_permission_check(fake):
    s = DiscordSetup(TOKEN, client=fake.api())
    assert s.permission_check(GUILD_ID) == {"ok": True, "in_server": True, "missing": [], "invite_url": None}
    fake.bot_role_permissions &= ~(1 << 29)  # invited before share links
    r = s.permission_check(GUILD_ID)
    assert not r["ok"] and r["missing"] == ["Manage Webhooks"]
    assert f"permissions={BOT_PERMISSIONS}" in r["invite_url"] and f"guild_id={GUILD_ID}" in r["invite_url"]
    fake.bot_role_permissions = 1 << 3  # Administrator covers everything
    assert s.permission_check(GUILD_ID)["ok"]
    fake.bot_in_guild = False
    r = s.permission_check(GUILD_ID)
    assert not r["ok"] and not r["in_server"] and r["invite_url"]


def test_permissions_route(app_client, fake):
    client, _, _ = app_client
    assert client.get("/api/settings/discord/permissions", headers=H).json() == {"configured": False}
    client.post("/api/settings/discord/connect", headers=H,
                json={"bot_token": TOKEN, "server_id": GUILD_ID, "server_name": "SharD"})
    fake.bot_role_permissions &= ~(1 << 29)
    r = client.get("/api/settings/discord/permissions", headers=H).json()
    assert r["configured"] and r["missing"] == ["Manage Webhooks"] and r["server_name"] == "SharD"
