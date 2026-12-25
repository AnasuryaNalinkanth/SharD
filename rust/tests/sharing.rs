//! Share links between an owner (Discord) and friends (local storage)
//! against one fake Discord (ports of test_sharing.py and test_sharing_extras.py).

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use futures_util::StreamExt;
use serde_json::{json, Value};
use shard::error::Error;
use shard::library::Library;
use shard::sharing::{open_bundle, parse_link, seal_bundle, DAY};
use shard::storage::local::LocalStorage;
use shard::storage::DynStorage;

fn owner(f: &FakeDiscord, root: &std::path::Path) -> Arc<Library> {
    let ch = f.add_channel("shard-storage", Value::Null);
    let lib = library_on_net(root, f.storage(&ch), f);
    shard::config::UserConfig {
        storage_provider: "discord".into(),
        discord_bot_token: TOKEN.into(),
        discord_guild_id: GUILD_ID.into(),
        discord_channel_id: ch,
        ..Default::default()
    }
    .save(&root.join("config.json"))
    .unwrap();
    lib
}

fn friend(f: &FakeDiscord, root: &std::path::Path) -> Arc<Library> {
    library_on_net(root, Arc::new(LocalStorage::new(&root.join("storage"), CAP).unwrap()), f)
}

fn library_on_net(root: &std::path::Path, adapter: DynStorage, f: &FakeDiscord) -> Arc<Library> {
    let engine = shard::engine::FileEngine::new(
        adapter,
        shard::manifest::ManifestStore::open(&root.join("manifests")).unwrap(),
        CHUNK,
        &root.join("staging"),
        FAST,
        vec![Arc::new(LocalStorage::new(&root.join("storage"), CAP).unwrap())],
        Some(Arc::new(shard::crypto::Keyring::open(&root.join("keys")).unwrap())),
        true,
    )
    .unwrap();
    let lib = Library::with_engine(root, f.net(), engine).unwrap();
    lib.transfers.start();
    lib
}

async fn add(lib: &Library, dir: &std::path::Path, size: usize, name: &str) -> (shard::library::FileInfo, Vec<u8>) {
    let b = data(size, size as u64);
    let p = write(dir, name, &b);
    (lib.add(&p, name, "").await.unwrap(), b)
}

async fn range(lib: &Library, rid: &str, i: usize, a: u64, b: u64) -> Vec<u8> {
    let r = lib.sharing.reader(rid, i).await.unwrap();
    let mut s = Box::pin(r.stream(a, b, None));
    let mut out = vec![];
    while let Some(x) = s.next().await {
        out.extend_from_slice(&x.unwrap());
    }
    out
}

fn sid(v: &Value) -> String {
    v["id"].as_str().unwrap().to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn link_opens_previews_and_transfers_into_a_friends_library() {
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    let o = owner(&f, &d.path().join("owner"));
    let fr = friend(&f, &d.path().join("friend"));
    let (info, bytes) = add(&o, d.path(), 4500, "holiday.mp4").await;
    assert!(info.shared_by.is_none(), "your own files have no Shard by line");
    (*o.owner_name.write().unwrap(), *o.owner_username.write().unwrap()) = ("Nelly".into(), "nelly".into());
    let share = o.sharing.create_many(&[info.id.clone()], &[], 30, None, None, None).await.unwrap();
    assert!(share["link"].as_str().unwrap().starts_with("shard://link/") && share["name"] == "holiday.mp4");
    assert_eq!(share["expires_at"].as_f64().unwrap() - share["created_at"].as_f64().unwrap(), 30.0 * DAY);
    // the link channel is private and holds only encrypted pieces + the bundle
    let ch = f.s().guild_channels.last().unwrap().clone();
    assert!(ch["name"].as_str().unwrap().starts_with("shard-link-"));
    let cid = ch["id"].as_str().unwrap().to_string();
    assert_eq!(f.messages(&cid), 5 + 1);
    {
        let s = f.s();
        for m in &s.channels[&cid] {
            let key = m["attachments"][0]["url"].as_str().unwrap().split("/cdn").nth(1).unwrap().split('?').next().unwrap().to_string();
            assert!(!s.blobs[&key].windows(200).any(|w| w == &bytes[..200]));
        }
    }
    let got = fr.sharing.open_link(share["link"].as_str().unwrap(), None).await.unwrap();
    assert!(got["name"] == "holiday.mp4" && got["size"] == 4500 && got["expired"] == false);
    assert_eq!(got["shared_by"], json!({"name": "nelly", "account": true}));
    let rid = sid(&got);
    assert_eq!(range(&fr, &rid, 0, 1500, 3999).await, bytes[1500..4000].to_vec());
    let job = fr.sharing.save_to_library(&rid, "", 0, true).await.unwrap();
    assert!(fr.transfers.wait_idle(Duration::from_secs(10)).await);
    assert_eq!(fr.transfers.get(&sid(&job)).unwrap()["state"], "done");
    let mine = fr.get(job["file_id"].as_str().unwrap()).unwrap();
    assert!(mine.name == "holiday.mp4" && mine.provider == "local");
    assert_eq!(mine.shared_by, Some(shard::manifest::SharedBy { name: "nelly".into(), account: true }));
    // it stays with the file
    fr.set_starred(&mine.id, true).await.unwrap();
    assert_eq!(fr.get(&mine.id).unwrap().shared_by, mine.shared_by);
    let out = d.path().join("back.mp4");
    fr.restore_to(&mine.id, &out, false).await.unwrap();
    assert_eq!(std::fs::read(out).unwrap(), bytes);
    assert_eq!(fr.sharing.received(&rid).unwrap()["saved_file_id"], json!(mine.id));
    assert!(f.s().webhook_seen_auth.iter().all(|a| a.is_none()), "webhook calls never carry a bot token");
    // the owner's activity says so, and opening again isn't logged twice
    fr.sharing.open_link(share["link"].as_str().unwrap(), None).await.unwrap();
    let texts: Vec<String> = fr.activity.entries().iter().map(|e| e["text"].as_str().unwrap().to_string()).collect();
    assert_eq!(texts.iter().filter(|t| t.starts_with("Opened a shared link")).count(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn revoke_kills_the_link_but_not_the_saved_copy_and_links_expire() {
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    let o = owner(&f, &d.path().join("owner"));
    let fr = friend(&f, &d.path().join("friend"));
    let (info, bytes) = add(&o, d.path(), 2500, "a.bin").await;
    let share = o.sharing.create_many(&[info.id.clone()], &[], 30, None, None, None).await.unwrap();
    let got = fr.sharing.open_link(share["link"].as_str().unwrap(), None).await.unwrap();
    let job = fr.sharing.save_to_library(&sid(&got), "", 0, true).await.unwrap();
    assert!(fr.transfers.wait_idle(Duration::from_secs(10)).await);
    let channel = f.s().guild_channels.last().unwrap()["id"].as_str().unwrap().to_string();
    o.sharing.revoke(&sid(&share), false).await.unwrap();
    assert!(o.sharing.list_shares().is_empty());
    assert!(!f.s().channels.contains_key(&channel) && f.s().webhooks.is_empty());
    let e = fr.sharing.open_link(share["link"].as_str().unwrap(), None).await.unwrap_err();
    assert!(e.to_string().contains("revoked"), "{e}");
    let kept = d.path().join("kept");
    fr.restore_to(job["file_id"].as_str().unwrap(), &kept, false).await.unwrap();
    assert_eq!(std::fs::read(kept).unwrap(), bytes);

    // expiry (7 days), and the owner's sweep revokes it
    let share = o.sharing.create_many(&[info.id.clone()], &[], 7, None, None, None).await.unwrap();
    assert_eq!(share["expires_at"].as_f64().unwrap() - share["created_at"].as_f64().unwrap(), 7.0 * DAY);
    for bad in [0, 31] {
        assert!(o.sharing.create_many(&[info.id.clone()], &[], bad, None, None, None).await.unwrap_err().to_string().contains("1 to 30"));
    }
    fr.sharing.open_link(share["link"].as_str().unwrap(), None).await.unwrap();
    *fr.sharing.clock_offset.lock().unwrap() = 7.0 * DAY + 1.0;
    assert!(fr.sharing.open_link(share["link"].as_str().unwrap(), None).await.unwrap_err().to_string().contains("expired"));
    assert!(fr.sharing.list_received().iter().any(|r| r["expired"] == true));
    assert_eq!(o.sharing.sweep().await.unwrap(), 0, "not yet");
    *o.sharing.clock_offset.lock().unwrap() = 7.0 * DAY + 1.0;
    assert_eq!(o.sharing.sweep().await.unwrap(), 1);
    assert!(o.sharing.list_shares().is_empty());
    let types: Vec<String> = o.activity.entries().iter().map(|e| e["type"].as_str().unwrap().to_string()).collect();
    assert!(types.contains(&"share_revoked".to_string()) && types.contains(&"share_expired".to_string()));
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_links_missing_permissions_and_no_bot() {
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    let o = owner(&f, &d.path().join("owner"));
    let fr = friend(&f, &d.path().join("friend"));
    assert!(parse_link("https://example.com/whatever").is_err());
    let (info, _) = add(&o, d.path(), 100, "x.txt").await;
    let link = o.sharing.create_many(&[info.id.clone()], &[], 30, None, None, None).await.unwrap()["link"].as_str().unwrap().to_string();
    let wrong = format!("{}{}", &link[..link.len() - 4], if link.ends_with("AAAA") { "BBBB" } else { "AAAA" });
    assert!(fr.sharing.open_link(&wrong, None).await.unwrap_err().to_string().contains("key"));

    f.s().can_manage_webhooks = false;
    let before = f.s().guild_channels.len();
    let e = o.sharing.create_many(&[info.id.clone()], &[], 30, None, None, None).await.unwrap_err();
    assert!(matches!(e, Error::Auth(ref m) if m.contains("Manage Webhooks")));
    assert_eq!(f.s().guild_channels.len(), before, "the half-made channel was deleted");

    let (mine, _) = add(&fr, d.path(), 100, "y.txt").await;
    assert!(fr.sharing.create_many(&[mine.id], &[], 30, None, None, None).await.unwrap_err().to_string().contains("in Settings"));
}

#[tokio::test(flavor = "multi_thread")]
async fn folder_links_keep_structure() {
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    let o = owner(&f, &d.path().join("owner"));
    let fr = friend(&f, &d.path().join("friend"));
    let trip = o.create_folder("Trip", "").await.unwrap();
    let day = o.create_folder("Day 1", trip["id"].as_str().unwrap()).await.unwrap();
    let (a, _) = add(&o, d.path(), 2500, "a.mp4").await;
    let (b, db) = add(&o, d.path(), 1300, "b.txt").await;
    let (c, _) = add(&o, d.path(), 700, "c.txt").await;
    o.move_to(&a.id, trip["id"].as_str().unwrap()).await.unwrap();
    o.move_to(&b.id, day["id"].as_str().unwrap()).await.unwrap();
    let share = o.sharing.create_many(&[], &[sid(&trip)], 3, None, None, None).await.unwrap();
    assert_eq!((share["name"].clone(), share["count"].clone(), share["size"].clone()), (json!("Trip"), json!(2), json!(3800)));
    let got = fr.sharing.open_link(share["link"].as_str().unwrap(), None).await.unwrap();
    assert!(got["count"] == 2 && got["name"] == "Trip");
    let mut paths: Vec<String> = got["files"].as_array().unwrap().iter().map(|x| x["path"].as_str().unwrap().to_string()).collect();
    paths.sort();
    assert_eq!(paths, ["Trip/Day 1/b.txt", "Trip/a.mp4"]);
    let ib = got["files"].as_array().unwrap().iter().find(|x| x["name"] == "b.txt").unwrap()["index"].as_u64().unwrap() as usize;
    assert_eq!(range(&fr, &sid(&got), ib, 100, 199).await, db[100..200].to_vec());
    let r = fr.sharing.save_all(&sid(&got), "").await.unwrap();
    assert_eq!(r["jobs"].as_array().unwrap().len(), 2);
    assert!(fr.transfers.wait_idle(Duration::from_secs(10)).await);
    let mine: std::collections::HashMap<String, shard::library::FileInfo> = fr.list().into_iter().map(|x| (x.name.clone(), x)).collect();
    assert!(mine["a.mp4"].path == "Trip" && mine["b.txt"].path == "Trip/Day 1");
    let mixed = o.sharing.create_many(&[c.id], &[sid(&day)], 30, None, None, None).await.unwrap();
    assert!(mixed["name"] == "2 files" && mixed["count"] == 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn password_links_and_links_for_one_person() {
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    let o = owner(&f, &d.path().join("owner"));
    let fr = friend(&f, &d.path().join("friend"));
    let stranger = friend(&f, &d.path().join("stranger"));
    let (info, bytes) = add(&o, d.path(), 1800, "secret.txt").await;
    assert!(o.sharing.create_many(&[info.id.clone()], &[], 30, Some("short"), None, None).await.unwrap_err().to_string().contains("at least 8"));
    let share = o.sharing.create_many(&[info.id.clone()], &[], 30, Some("correct horse"), None, None).await.unwrap();
    assert!(share["protection"] == "password" && share["link"].as_str().unwrap().contains("#p."));
    let link = share["link"].as_str().unwrap();
    assert!(matches!(fr.sharing.open_link(link, None).await, Err(Error::LinkLocked { needs: "password", .. })));
    assert!(fr.sharing.open_link(link, Some("wrong password")).await.unwrap_err().to_string().contains("wrong"));
    let got = fr.sharing.open_link(link, Some("correct horse")).await.unwrap();
    assert_eq!(got["protection"], "password");
    assert_eq!(range(&fr, &sid(&got), 0, 0, 99).await, bytes[..100].to_vec(), "kept unlocked on this PC");
    assert_eq!(o.sharing.list_shares()[0]["link"], share["link"]);
    assert!(o.sharing.shares()[share["id"].as_str().unwrap()].get("key").is_none(), "the key itself isn't kept");

    *fr.owner_name.write().unwrap() = "Alex".into();
    let me = fr.sharing.my_id().unwrap();
    assert!(me["id"].as_str().unwrap().starts_with("shard://id/") && me["id"].as_str().unwrap().ends_with("#Alex"));
    assert_eq!(me["fingerprint"].as_str().unwrap().len(), 19);
    let contact = o.sharing.add_contact(me["id"].as_str().unwrap(), "").unwrap();
    assert!(contact["name"] == "Alex" && contact["fingerprint"] == me["fingerprint"]);
    let share = o.sharing.create_many(&[info.id.clone()], &[], 30, None, Some(contact["id"].as_str().unwrap()), None).await.unwrap();
    assert!(share["protection"] == "person" && share["recipient"] == "Alex" && share["link"].as_str().unwrap().contains("#r."));
    assert!(matches!(stranger.sharing.open_link(share["link"].as_str().unwrap(), None).await, Err(Error::LinkLocked { needs: "person", .. })));
    let got = fr.sharing.open_link(share["link"].as_str().unwrap(), None).await.unwrap();
    assert_eq!(range(&fr, &sid(&got), 0, 0, 1799).await, bytes);
    assert!(o.sharing.create_many(&[info.id.clone()], &[], 30, Some("long enough"), Some(contact["id"].as_str().unwrap()), None).await.unwrap_err().to_string().contains("not both"));
    assert!(o.sharing.create_many(&[info.id.clone()], &[], 30, None, Some("shard://id/nope"), None).await.unwrap_err().to_string().contains("SharD ID"));

    // a person link opens on the friend's new PC with their recovery key
    let rk = fr.keyring().primary().recovery_key();
    let newpc = friend(&f, &d.path().join("friend-new-pc"));
    newpc.keyring().add(shard::crypto::MasterKey::from_recovery_key(&rk).unwrap()).unwrap();
    assert_eq!(newpc.sharing.open_link(share["link"].as_str().unwrap(), None).await.unwrap()["size"], 1800);
}

#[test]
fn old_single_file_bundles_still_open() {
    let key = shard::util::random_bytes::<32>();
    let v1 = json!({"v": 1, "share_id": "a".repeat(32), "name": "x.txt", "size": 1, "sha256": "0".repeat(64), "chunk_size": 10,
                    "chunks": [], "mime": "text/plain", "thumbnail": null, "from": "", "created_at": 0, "expires_at": 1});
    let b = open_bundle(&key, &seal_bundle(&key, &v1)).unwrap();
    assert!(b["v"] == 2 && b["title"] == "x.txt" && b["files"][0]["uid"] == "a".repeat(32));
}

#[tokio::test(flavor = "multi_thread")]
async fn share_routes() {
    std::env::set_var("CHUNK_SIZE_BYTES", "1000");
    std::env::set_var("LOCAL_OBJECT_LIMIT_BYTES", "2000");
    std::env::set_var("DISCORD_MAX_UPLOAD_BYTES", "2000");
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    let os = pc(&f, &d.path().join("owner")).await;
    connect(&os).await;
    let fs = pc(&f, &d.path().join("friend")).await;
    fs.state.library().unwrap().transfers.start();
    let one = upload(&os, "one.txt", &data(1100, 1), "").await;
    let two = upload(&os, "two.txt", &data(1200, 2), "").await;
    let note = data(2100, 3);
    let n = upload(&os, "note.txt", &note, "").await;
    assert_eq!(os.http.post(os.url(&format!("/api/files/{}/share", sid(&n)))).send().await.unwrap().status(), 401);
    let (c, share) = os.json(os.post(&format!("/api/files/{}/share", sid(&n)))).await;
    assert_eq!(c, 201, "{share}");
    assert_eq!(os.json(os.get("/api/shares")).await.1.as_array().unwrap().len(), 1);
    let (c, opened) = fs.json(fs.post("/api/links/open").json(&json!({"link": share["link"]}))).await;
    assert_eq!(c, 200, "{opened}");
    let lid = sid(&opened);
    let r = fs.get(&format!("/api/links/{lid}/stream")).header("Range", "bytes=10-19").send().await.unwrap();
    assert_eq!(r.status(), 206);
    assert_eq!(r.bytes().await.unwrap().to_vec(), note[10..20].to_vec());
    assert_eq!(fs.json(fs.post("/api/links/open").json(&json!({"link": "shard://link/nope-not-a-link"}))).await.0, 400);
    assert_eq!(os.req(reqwest::Method::DELETE, &format!("/api/shares/{}", sid(&share))).send().await.unwrap().status(), 204);
    assert_eq!(os.json(os.get("/api/shares")).await.1, json!([]));
    assert_eq!(fs.req(reqwest::Method::DELETE, &format!("/api/links/{lid}")).send().await.unwrap().status(), 204);
    assert_eq!(fs.json(fs.get("/api/links")).await.1, json!([]));
    assert_eq!(os.json(os.post(&format!("/api/files/{}/share", sid(&n))).json(&json!({"days": 45}))).await.0, 422);

    // several files with a password; the friend saves them
    let (c, many) = os.json(os.post("/api/shares").json(&json!({"files": [sid(&one), sid(&two)], "password": "open sesame"}))).await;
    assert_eq!(c, 201, "{many}");
    assert_eq!(os.json(os.post("/api/shares").json(&json!({"files": ["../x"]}))).await.0, 400);
    let r = fs.post("/api/links/open").json(&json!({"link": many["link"]})).send().await.unwrap();
    assert_eq!(r.status(), 400);
    assert_eq!(r.headers()["x-shard-needs"], "password");
    let (_, opened) = fs.json(fs.post("/api/links/open").json(&json!({"link": many["link"], "password": "open sesame"}))).await;
    assert_eq!(opened["count"], 2);
    assert_eq!(fs.get(&format!("/api/links/{}/stream?i=5", sid(&opened))).send().await.unwrap().status(), 404);
    assert_eq!(fs.get(&format!("/api/links/{}/stream?i=1", sid(&opened))).header("Range", "bytes=0-9").send().await.unwrap().status(), 206);
    let (c, saved) = fs.json(fs.post(&format!("/api/links/{}/save", sid(&opened))).json(&json!({}))).await;
    assert!(c == 202 && saved["jobs"].as_array().unwrap().len() == 2, "{saved}");
    let (c, single) = fs.json(fs.post(&format!("/api/links/{}/save", sid(&opened))).json(&json!({"index": 0}))).await;
    assert!(c == 202 && single["kind"] == "upload");

    // contacts
    let (_, me) = fs.json(fs.get("/api/sharing/me")).await;
    assert!(me["id"].as_str().unwrap().ends_with("#Ana"));
    assert_eq!(os.json(os.post("/api/contacts").json(&json!({"id": me["id"], "name": "Friend"}))).await.0, 201);
    assert_eq!(os.json(os.get("/api/contacts")).await.1[0]["name"], "Friend");
    assert_eq!(os.json(os.post("/api/contacts").json(&json!({"id": "shard://id/bad-bad-bad-bad-bad"}))).await.0, 400);
    let id = me["id"].as_str().unwrap();
    assert_eq!(os.req(reqwest::Method::DELETE, &format!("/api/contacts?id={}", shard::app::oauth::urlencode(id))).send().await.unwrap().status(), 204);
    assert_eq!(os.json(os.get("/api/contacts")).await.1, json!([]));
}
