//! Discord adapter, setup helpers and the settings routes against a fake
//! Discord over real HTTP (port of test_discord.py).

mod common;

use std::sync::Arc;

use bytes::Bytes;
use common::*;
use serde_json::{json, Value};
use shard::engine::FileEngine;
use shard::error::Error;
use shard::manifest::ManifestStore;
use shard::storage::discord::{DiscordSetup, DiscordStorage, BOT_PERMISSIONS, CHANNEL_BOT_ALLOW, VIEW_CHANNEL};
use shard::storage::local::LocalStorage;
use shard::storage::{DynStorage, Storage};

#[tokio::test(flavor = "multi_thread")]
async fn put_get_delete_roundtrip_and_token_never_reaches_cdn() {
    let f = FakeDiscord::start().await;
    let ch = f.add_channel("shard-storage", Value::Null);
    let a = f.storage(&ch);
    let r = a.put(Bytes::from_static(b"hello shard")).await.unwrap();
    assert!(r.starts_with(&format!("{ch}:")));
    assert_eq!(&a.get(&r).await.unwrap()[..], b"hello shard");
    a.delete(&r).await.unwrap();
    assert!(matches!(a.get(&r).await, Err(Error::ObjectNotFound(_))));
    a.delete(&r).await.unwrap(); // idempotent
    assert!(f.s().cdn_seen_auth.iter().all(|x| x.is_none()));
    assert!(!format!("{:?}", a).contains(TOKEN));
}

#[tokio::test(flavor = "multi_thread")]
async fn cap_enforced_before_upload_and_rate_limits_waited_out() {
    let f = FakeDiscord::start().await;
    let ch = f.add_channel("shard-storage", Value::Null);
    let small = DiscordStorage::new(&f.net(), TOKEN, &ch, 100).unwrap();
    assert!(matches!(small.put(Bytes::from(vec![b'x'; 101])).await, Err(Error::TooLarge(_))));
    assert!(!f.s().calls.iter().any(|c| c.starts_with("POST")));
    let a = f.storage(&ch);
    f.s().fail_next = vec![429, 429];
    let r = a.put(Bytes::from_static(b"abc")).await.unwrap();
    assert_eq!(&a.get(&r).await.unwrap()[..], b"abc");
    assert!(a.parallel.limit() < 4, "a 429 halves how many pieces move at once");
}

#[tokio::test(flavor = "multi_thread")]
async fn server_errors_are_retried_and_scans_find_missing_and_corrupt_pieces() {
    let f = FakeDiscord::start().await;
    let ch = f.add_channel("shard-storage", Value::Null);
    let d = tempfile::tempdir().unwrap();
    let a: DynStorage = f.storage(&ch);
    let e = FileEngine::new(a.clone(), ManifestStore::open(&d.path().join("m")).unwrap(), CHUNK, &d.path().join("st"), FAST, vec![], None, false).unwrap();
    f.s().fail_next = vec![502];
    let b = data(2500, 1);
    let (fid, m) = e.store_file(&write(d.path(), "a", &b), None).await.unwrap();
    assert!(m.provider == "discord" && m.chunks.len() == 3);
    let out = d.path().join("o");
    e.restore_file(&fid, &out, false, None).await.unwrap();
    assert_eq!(std::fs::read(out).unwrap(), b);

    let (fid2, m2) = e.store_file(&write(d.path(), "b", &data(3500, 2)), None).await.unwrap();
    a.delete(&m2.chunks[2].storage_ref).await.unwrap(); // someone deleted a message in Discord
    assert_eq!(e.check_file(&fid2).await.unwrap().missing, vec![2]);

    let key = f.s().blobs.keys().next().cloned().unwrap();
    f.s().blobs.get_mut(&key).unwrap()[0] ^= 0xff;
    assert!(!e.check_file(&fid).await.unwrap().ok() || !e.check_file(&fid2).await.unwrap().ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_token_is_permanent_and_bad_refs_rejected() {
    let f = FakeDiscord::start().await;
    let ch = f.add_channel("shard-storage", Value::Null);
    let wrong = DiscordStorage::new(&f.net(), "WRONG.token-value-xxxxxxxxxxxxxxxx", &ch, CAP).unwrap();
    assert!(matches!(wrong.put(Bytes::from_static(b"x")).await, Err(Error::Auth(_))));
    assert!(!wrong.health().await);
    let a = f.storage(&ch);
    for r in ["../x", "1:2:3", "abc:1", ""] {
        assert!(a.get(r).await.unwrap_err().is_storage(), "{r}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn list_refs_pages_and_skips_other_messages() {
    let f = FakeDiscord::start().await;
    let ch = f.add_channel("shard-storage", Value::Null);
    let a = f.storage(&ch);
    let mut refs = std::collections::HashSet::new();
    for i in 0..205 {
        refs.insert(a.put(Bytes::from(format!("{i}"))).await.unwrap());
    }
    f.s().channels.get_mut(&ch).unwrap().push(json!({"id": "99999999", "author": {"id": "42"}, "attachments": []}));
    let listed: std::collections::HashSet<String> = a.list_refs().await.unwrap().into_iter().collect();
    assert_eq!(listed, refs);
}

#[tokio::test(flavor = "multi_thread")]
async fn downloads_prefetch_links_in_pages_instead_of_one_lookup_per_piece() {
    let f = FakeDiscord::start().await;
    let ch = f.add_channel("shard-storage", Value::Null);
    let d = tempfile::tempdir().unwrap();
    let up: DynStorage = f.storage(&ch);
    let e = FileEngine::new(up, ManifestStore::open(&d.path().join("m")).unwrap(), CHUNK, &d.path().join("st"), FAST, vec![], None, false).unwrap();
    let b = data(30_500, 3);
    let (fid, _) = e.store_file(&write(d.path(), "a", &b), None).await.unwrap();
    // a fresh adapter (no cached links, like the next launch)
    let fresh: DynStorage = f.storage(&ch);
    e.use_primary(fresh);
    let before = f.s().calls.iter().filter(|c| c.starts_with("GET /channels")).count();
    let out = d.path().join("o");
    e.restore_file(&fid, &out, false, None).await.unwrap();
    assert_eq!(std::fs::read(out).unwrap(), b);
    let lookups = f.s().calls.iter().filter(|c| c.starts_with("GET /channels")).count() - before;
    assert!(lookups <= 3, "31 pieces took {lookups} API calls");
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_reconcile_is_opt_in() {
    let f = FakeDiscord::start().await;
    let ch = f.add_channel("shard-storage", Value::Null);
    let d = tempfile::tempdir().unwrap();
    let a: DynStorage = f.storage(&ch);
    let local: DynStorage = Arc::new(LocalStorage::new(&d.path().join("s"), CAP).unwrap());
    let e = FileEngine::new(a.clone(), ManifestStore::open(&d.path().join("m")).unwrap(), CHUNK, &d.path().join("st"), FAST, vec![local], None, false).unwrap();
    a.put(Bytes::from_static(b"orphan from another install")).await.unwrap();
    e.store_file(&write(d.path(), "a", &data(1500, 4)), None).await.unwrap();
    assert_eq!(e.reconcile(false, &Default::default()).await.unwrap().orphans_removed, 0);
    assert_eq!(e.reconcile(true, &Default::default()).await.unwrap().orphans_removed, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn files_on_old_provider_stay_readable_after_switch() {
    let f = FakeDiscord::start().await;
    let ch = f.add_channel("shard-storage", Value::Null);
    let d = tempfile::tempdir().unwrap();
    let lib = local_library(d.path());
    let old = lib.add(&write(d.path(), "old.bin", &data(1200, 5)), "old.bin", "").await.unwrap();
    lib.engine.use_primary(f.storage(&ch));
    let new = lib.add(&write(d.path(), "new.bin", &data(1300, 6)), "new.bin", "").await.unwrap();
    assert_eq!((old.provider.as_str(), new.provider.as_str()), ("local", "discord"));
    for info in [old, new] {
        let out = d.path().join(format!("r-{}", info.name));
        lib.restore_to(&info.id, &out, false).await.unwrap();
        assert_eq!(std::fs::metadata(out).unwrap().len(), info.size);
        lib.delete(&info.id).await.unwrap();
    }
    assert_eq!(f.messages(&ch), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn setup_describe_channels_and_permissions() {
    let f = FakeDiscord::start().await;
    let s = DiscordSetup::new(&f.net(), TOKEN);
    let d = s.describe().await.unwrap();
    assert_eq!(d["servers"], json!([{"id": GUILD_ID, "name": "SharD"}]));
    let invite = d["invite_url"].as_str().unwrap();
    assert!(invite.starts_with("https://discord.com/oauth2/authorize") && invite.contains("client_id=1111") && invite.contains(&format!("permissions={BOT_PERMISSIONS}")));

    let first = s.ensure_storage_channel(GUILD_ID, "shard-storage").await.unwrap();
    let second = s.ensure_storage_channel(GUILD_ID, "shard-storage").await.unwrap();
    assert!(first["created"].as_bool().unwrap() && !second["created"].as_bool().unwrap() && first["id"] == second["id"]);
    assert!(first["private"].as_bool().unwrap());
    let ows = f.s().guild_channels.last().unwrap()["permission_overwrites"].clone();
    let by: std::collections::HashMap<String, Value> = ows.as_array().unwrap().iter().map(|o| (o["id"].as_str().unwrap().to_string(), o.clone())).collect();
    assert!(by[GUILD_ID]["deny"].as_str().unwrap().parse::<u64>().unwrap() & VIEW_CHANNEL != 0 && by[GUILD_ID]["type"] == 0);
    assert_eq!(by[BOT_ID]["allow"].as_str().unwrap().parse::<u64>().unwrap(), CHANNEL_BOT_ALLOW);
    assert_eq!(by[BOT_ID]["type"], 1);

    f.add_channel("shard-index", json!([{"id": GUILD_ID, "type": 0, "allow": "0", "deny": VIEW_CHANNEL.to_string()}]));
    assert!(s.ensure_storage_channel(GUILD_ID, "shard-index").await.unwrap()["private"].as_bool().unwrap());
    f.add_channel("public-one", Value::Null);
    let p = s.ensure_storage_channel(GUILD_ID, "public-one").await.unwrap();
    assert!(!p["created"].as_bool().unwrap() && !p["private"].as_bool().unwrap());

    f.s().can_manage_channels = false;
    let e = s.ensure_storage_channel(GUILD_ID, "brand-new").await.unwrap_err();
    assert!(matches!(e, Error::Auth(ref m) if m.contains("Manage Channels")));

    assert_eq!(s.permission_check(GUILD_ID).await.unwrap(), json!({"ok": true, "in_server": true, "missing": [], "invite_url": null}));
    f.s().bot_role_permissions &= !(1 << 29); // invited before share links
    let r = s.permission_check(GUILD_ID).await.unwrap();
    assert_eq!(r["missing"], json!(["Manage Webhooks"]));
    assert!(r["invite_url"].as_str().unwrap().contains(&format!("guild_id={GUILD_ID}")));
    f.s().bot_role_permissions = 1 << 3; // Administrator covers everything
    assert_eq!(s.permission_check(GUILD_ID).await.unwrap()["ok"], true);
    f.s().bot_in_guild = false;
    let r = s.permission_check(GUILD_ID).await.unwrap();
    assert!(r["ok"] == false && r["in_server"] == false && r["invite_url"].is_string());
}

/// A kept-open connection can be closed by the other side just as it is used
/// again; checking the bot must not fail because of that.
#[tokio::test(flavor = "multi_thread")]
async fn setup_checks_survive_a_dropped_connection() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = format!("http://{}/api/v10", listener.local_addr().unwrap());
    let dropped = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = dropped.clone();
    tokio::spawn(async move {
        for n in 0.. {
            let (mut c, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let got = c.read(&mut buf).await.unwrap_or(0);
            if n % 2 == 0 {
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                continue; // hang up without an answer
            }
            let body = if String::from_utf8_lossy(&buf[..got]).contains("/guilds") { r#"[{"id":"2222","name":"SharD"}]"# } else { r#"{"id":"1111","name":"Bot"}"# };
            let _ = c.write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}", body.len()).as_bytes()).await;
        }
    });
    let d = DiscordSetup::new(&shard::storage::discord::Net::new(&api), TOKEN).describe().await.unwrap();
    assert_eq!(d["servers"][0]["id"], "2222");
    assert_eq!(dropped.load(std::sync::atomic::Ordering::SeqCst), 2, "each request was dropped once and asked again");
}

#[tokio::test(flavor = "multi_thread")]
async fn connect_flow_switches_uploads_to_discord_and_back() {
    std::env::set_var("CHUNK_SIZE_BYTES", "1000");
    std::env::set_var("LOCAL_OBJECT_LIMIT_BYTES", "2000");
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    let st = signed_in(d.path(), f.net()).await;
    let srv = serve(st.clone(), Some(f.net())).await;
    let (_, s) = srv.json(srv.get("/api/settings/storage")).await;
    assert_eq!(s["provider"], "local");
    assert_eq!(srv.json(srv.get("/api/settings/discord/permissions")).await.1, json!({"configured": false}));
    let (c, v) = srv.json(srv.post("/api/settings/discord/verify").json(&json!({"bot_token": TOKEN}))).await;
    assert_eq!((c, v["servers"][0]["id"].clone()), (200, json!(GUILD_ID)));

    // no token sent and none saved
    assert_eq!(srv.json(srv.post("/api/settings/discord/verify").json(&json!({"bot_token": ""}))).await.0, 422);
    // a bad token changes nothing
    let (c, _) = srv.json(srv.post("/api/settings/discord/connect").json(&json!({"bot_token": "WRONG.token-value-xxxxxxxxxxxx", "server_id": GUILD_ID}))).await;
    assert_eq!(c, 400);
    assert_eq!(st.library().unwrap().engine.adapter().caps().name, "local");

    let r = srv.post("/api/settings/discord/connect").json(&json!({"bot_token": format!("Bot {TOKEN}"), "server_id": GUILD_ID, "server_name": "SharD"})).send().await.unwrap();
    assert_eq!(r.status(), 200);
    let text = r.text().await.unwrap();
    assert!(!text.contains(TOKEN));
    let body: Value = serde_json::from_str(&text).unwrap();
    assert!(body["provider"] == "discord" && body["channel_name"] == "shard-storage" && body["not_private"] == json!([]));
    let cfg = shard::config::UserConfig::load(&st.config_path().unwrap());
    assert_eq!(cfg.discord_bot_token, TOKEN);
    let ch = body["channel_id"].as_str().unwrap().to_string();
    assert_eq!(f.messages(&ch), 0, "the test upload was cleaned up");

    let up: Value = srv.http.post(srv.url("/api/files?name=a.bin")).header("X-SharD-Token", APP_TOKEN).body(vec![b'z'; 2500]).send().await.unwrap().json().await.unwrap();
    assert_eq!(up["provider"], "discord");
    assert_eq!(f.messages(&ch), 3);
    let got = srv.get(&format!("/api/files/{}/content", up["id"].as_str().unwrap())).send().await.unwrap().bytes().await.unwrap();
    assert_eq!(&got[..], &vec![b'z'; 2500][..]);
    // the file-list backup landed in #shard-index
    let (_, s) = srv.json(srv.get("/api/settings/storage")).await;
    assert_eq!(s["backup"]["backed_up"], 1);

    f.s().bot_role_permissions &= !(1 << 29);
    let (_, p) = srv.json(srv.get("/api/settings/discord/permissions")).await;
    assert!(p["configured"] == true && p["missing"] == json!(["Manage Webhooks"]) && p["server_name"] == "SharD");

    let (_, l) = srv.json(srv.post("/api/settings/storage/local")).await;
    assert_eq!(l["provider"], "local");
    let got = srv.get(&format!("/api/files/{}/content", up["id"].as_str().unwrap())).send().await.unwrap().bytes().await.unwrap();
    assert_eq!(got.len(), 2500);
    // and back again with the saved token, which never leaves the server
    let (c, v) = srv.json(srv.post("/api/settings/discord/verify").json(&json!({"bot_token": ""}))).await;
    assert!(c == 200 && v["servers"][0]["id"] == GUILD_ID && !v.to_string().contains(TOKEN));
    let (c, v) = srv.json(srv.post("/api/settings/discord/connect").json(&json!({"bot_token": "", "server_id": GUILD_ID, "server_name": "SharD"}))).await;
    assert!(c == 200 && v["provider"] == "discord" && v["channel_id"] == json!(ch));
    assert_eq!(st.library().unwrap().engine.adapter().caps().name, "discord");
    assert_eq!(srv.http.get(srv.url("/api/settings/storage")).send().await.unwrap().status(), 401);
}
