//! QuickSharDs: files sent through the page's own code (`web/send/send.js`, run
//! by Node) or by a hostile sender, collected by the owner's library.

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use common::*;
use serde_json::{json, Value};
use shard::library::Library;
use shard::sharing::receive::{piece_aad, seal_list, LIST_SENDER, PAGE};
use shard::sharing::DAY;

fn owner(f: &FakeDiscord, root: &Path) -> Arc<Library> {
    let ch = f.add_channel("shard-storage", Value::Null);
    shard::config::UserConfig {
        storage_provider: "discord".into(),
        discord_bot_token: TOKEN.into(),
        discord_guild_id: GUILD_ID.into(),
        discord_channel_id: ch.clone(),
        ..Default::default()
    }
    .save(&root.join("config.json"))
    .unwrap();
    let engine = shard::engine::FileEngine::new(
        f.storage(&ch),
        shard::manifest::ManifestStore::open(&root.join("manifests")).unwrap(),
        CHUNK,
        &root.join("staging"),
        FAST,
        vec![],
        Some(Arc::new(shard::crypto::Keyring::open(&root.join("keys")).unwrap())),
        true,
    )
    .unwrap();
    let lib = Library::with_engine(root, f.net(), engine).unwrap();
    lib.transfers.start();
    *lib.owner_name.write().unwrap() = "Ana".into();
    lib
}

/// Send like a person with the page open. The page's answer to the link.
async fn send(f: &FakeDiscord, link: &str, password: &str, from: &str, files: &[&Path]) -> Result<Value, String> {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../installer/try/send.mjs");
    let out = tokio::process::Command::new("node")
        .arg(script)
        .args([&f.api(), link, password, from])
        .args(files)
        .env("PIECE", "1000")
        .output()
        .await
        .expect("these tests need Node 22");
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).to_string());
    }
    Ok(serde_json::from_slice(&out.stdout).unwrap())
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap()
}

fn row(lib: &Library) -> Value {
    lib.receiving.list().unwrap()["links"][0].clone()
}

async fn idle(lib: &Library) {
    assert!(lib.transfers.wait_idle(Duration::from_secs(20)).await);
}

fn receive_channel(f: &FakeDiscord) -> Option<String> {
    f.s().guild_channels.iter().find(|c| c["name"].as_str().unwrap().starts_with("shard-receive-")).map(|c| c["id"].as_str().unwrap().to_string())
}

#[tokio::test(flavor = "multi_thread")]
async fn files_from_the_page_land_in_the_folder() {
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    let lib = owner(&f, &d.path().join("owner"));
    let l = lib.receiving.create("Trip photos", None, 7, None, 0).await.unwrap();
    assert!(s(&l, "link").starts_with(&format!("{PAGE}#1.")) && l["folder"] == "Trip photos");
    assert_eq!(l["expires_at"].as_f64().unwrap() - l["created_at"].as_f64().unwrap(), 7.0 * DAY);

    let (big, empty) = (data(4500, 1), vec![]);
    let a = write(&d.path().join("bo"), "beach é.jpg", &big);
    let b = write(&d.path().join("bo"), "empty.txt", &empty);
    let seen = send(&f, s(&l, "link"), "", "Bo", &[&a, &b]).await.unwrap();
    assert_eq!((s(&seen, "title"), s(&seen, "owner")), ("Trip photos", "Ana"));
    let ch = receive_channel(&f).unwrap();
    assert_eq!(f.messages(&ch), 5 + 1 + 1);
    {
        let st = f.s();
        for blob in st.blobs.values() {
            for secret in [&big[..100], b"beach", b"\"Bo\""] {
                assert!(!blob.windows(secret.len()).any(|w| w == secret), "Discord sees no contents, names or senders");
            }
        }
    }

    lib.receiving.check().await.unwrap();
    idle(&lib).await;
    assert_eq!(f.messages(&ch), 0, "collected files are removed from the channel");
    let mut got = lib.list();
    got.sort_by(|x, y| x.name.cmp(&y.name));
    assert_eq!(got.iter().map(|x| (x.name.as_str(), x.path.as_str(), x.size)).collect::<Vec<_>>(), [("beach é.jpg", "Trip photos", 4500), ("empty.txt", "Trip photos", 0)]);
    let typed = |n: &str| Some(shard::manifest::SharedBy { name: n.into(), account: false });
    assert!(got.iter().all(|x| x.shared_by == typed("Bo")), "a typed name is never shown as an account");
    let out = d.path().join("back");
    lib.restore_to(&got[0].id, &out, false).await.unwrap();
    assert_eq!(std::fs::read(out).unwrap(), big);
    let r = row(&lib);
    assert_eq!((r["count"].clone(), r["bytes"].clone(), r["problem"].clone()), (json!(2), json!(4500), Value::Null));
    assert!(r["items"].as_array().unwrap().iter().all(|i| i["sender"] == "Bo" && i["problem"] == ""));
    assert!(lib.activity.entries().iter().any(|e| e["text"].as_str().unwrap().starts_with("Received 'beach é.jpg' from Bo")));

    // someone else's file of the same name never replaces the first one
    let a2 = write(&d.path().join("cy"), "beach é.jpg", &data(300, 2));
    send(&f, s(&l, "link"), "", " @nelly", &[&a2, &a2]).await.unwrap();
    lib.receiving.check().await.unwrap();
    idle(&lib).await;
    let mut names: Vec<_> = lib.list().into_iter().map(|x| (x.name, x.versions)).collect();
    names.sort();
    assert_eq!(lib.list().iter().filter(|x| x.shared_by == typed("nelly")).count(), 2);
    assert_eq!(names, [("beach é (2).jpg", 0), ("beach é (3).jpg", 0), ("beach é.jpg", 0), ("empty.txt", 0)].map(|(n, v)| (n.to_string(), v)));

    // turning it off collects what is waiting, then removes every trace
    let last = write(&d.path().join("cy"), "last.txt", b"last");
    send(&f, s(&l, "link"), "", "", &[&last]).await.unwrap();
    lib.receiving.close(s(&l, "id"), false).await.unwrap();
    idle(&lib).await;
    assert!(lib.list().iter().any(|x| x.name == "last.txt" && x.shared_by == typed("")));
    assert!(receive_channel(&f).is_none() && f.s().webhooks.is_empty());
    assert_eq!(lib.receiving.list().unwrap()["links"], json!([]));
    assert!(send(&f, s(&l, "link"), "", "", &[&last]).await.unwrap_err().contains("turned off"));
    assert!(f.s().webhook_seen_auth.iter().all(|a| a.is_none()), "webhook calls never carry a bot token");
}

#[tokio::test(flavor = "multi_thread")]
async fn password_limit_folder_and_last_day() {
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    let lib = owner(&f, &d.path().join("owner"));
    let r = &lib.receiving;
    for (title, days, pw) in [("", 7, None), ("x", 0, None), ("x", 31, None), ("x", 7, Some("short"))] {
        assert!(r.create(title, None, days, pw, 0).await.is_err());
    }
    let docs = lib.create_folder("Client", "").await.unwrap()["id"].as_str().unwrap().to_string();
    let l = r.create("Documents", Some(&docs), 1, Some("correct horse"), 1000).await.unwrap();
    assert!(l["folder"] == "Client" && l["has_password"] == true);
    let link = s(&l, "link").to_string();
    assert!(link.contains("#1p."));
    let doc = write(d.path(), "doc.txt", &data(600, 3));
    assert!(send(&f, &link, "", "", &[&doc]).await.unwrap_err().contains("needs a password"));
    assert!(send(&f, &link, "wrong horse", "", &[&doc]).await.unwrap_err().contains("isn't right"));
    let doc2 = write(d.path(), "doc2.txt", &data(600, 4));
    send(&f, &link, "correct horse", "", &[&doc, &doc2]).await.unwrap();
    // the folder was deleted meanwhile: it is made again
    lib.trash_folder(&docs).await.unwrap();
    r.check().await.unwrap();
    idle(&lib).await;
    let got = lib.list();
    assert_eq!(got.iter().map(|x| (x.name.as_str(), x.path.as_str())).collect::<Vec<_>>(), [("doc.txt", "Documents")]);
    let refused = row(&lib)["items"].as_array().unwrap().iter().find(|i| i["name"] == "doc2.txt").unwrap().clone();
    assert!(s(&refused, "problem").contains("over the limit") && refused["file_id"] == "");
    assert_eq!(f.messages(&receive_channel(&f).unwrap()), 0);

    // sent before the last day ended, collected after: kept, then the link goes
    let late = write(d.path(), "late.txt", b"late");
    send(&f, &link, "correct horse", "", &[&late]).await.unwrap();
    *r.clock_offset.lock().unwrap() = DAY + 1.0;
    r.check().await.unwrap();
    idle(&lib).await;
    assert!(lib.list().iter().any(|x| x.name == "late.txt"));
    assert!(receive_channel(&f).is_none() && r.list().unwrap()["links"] == json!([]));
}

/// The parts of a link, as a hostile holder has them.
fn parts(link: &str) -> (Value, [u8; 32]) {
    let v: Value = serde_json::from_slice(&shard::util::unb64u(link.split_once("#1.").unwrap().1).unwrap()).unwrap();
    let k = shard::util::unb64u(s(&v, "k")).unwrap().try_into().unwrap();
    (v, k)
}

async fn post_as(f: &FakeDiscord, v: &Value, sender: &str, blob: Vec<u8>) -> String {
    let part = reqwest::multipart::Part::bytes(blob).file_name("x.bin");
    let form = reqwest::multipart::Form::new().text("payload_json", json!({"username": sender, "attachments": [{"id": 0, "filename": "x.bin"}]}).to_string()).part("files[0]", part);
    let r = reqwest::Client::new().post(format!("{}/webhooks/{}/{}?wait=true", f.api(), s(v, "h"), s(v, "t"))).multipart(form).send().await.unwrap();
    r.json::<Value>().await.unwrap()["id"].as_str().unwrap().to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_sends_are_refused_and_dont_block_good_ones() {
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    let lib = owner(&f, &d.path().join("owner"));
    let l = lib.receiving.create("In", None, 7, None, 0).await.unwrap();
    let (v, key) = parts(s(&l, "link"));
    let list = |name: &str, size: u64, pieces: Value, k: [u8; 32]| {
        seal_list(&key, json!({"v": 1, "key": shard::util::b64u(&k), "name": name, "size": size, "piece": 1000, "pieces": pieces}).as_object().unwrap())
    };
    let sealed = |k: u8, i, n, len: usize| shard::crypto::seal_with(&shard::crypto::aes(&[k; 32]), &vec![1u8; len], &piece_aad(i, n));

    post_as(&f, &v, LIST_SENDER, b"rubbish".to_vec()).await;
    post_as(&f, &v, "someone", b"not a list, left alone".to_vec()).await;
    let gone = list("missing.txt", 5, json!(["999999"]), [1; 32]);
    post_as(&f, &v, LIST_SENDER, gone).await;
    // says 5 bytes, sends 900
    let p = post_as(&f, &v, "p", sealed(2, 0, 1, 900)).await;
    post_as(&f, &v, LIST_SENDER, list("liar.txt", 5, json!([p]), [2; 32])).await;
    // pieces swapped
    let (p1, p0) = (post_as(&f, &v, "p", sealed(3, 1, 2, 1000)).await, post_as(&f, &v, "p", sealed(3, 0, 2, 1000)).await);
    post_as(&f, &v, LIST_SENDER, list("swapped.txt", 2000, json!([p1, p0]), [3; 32])).await;
    // a good one whose list was posted twice
    let ok = post_as(&f, &v, "p", sealed(4, 0, 1, 7)).await;
    for _ in 0..2 {
        post_as(&f, &v, LIST_SENDER, list("..\\..\\ok.txt", 7, json!([ok]), [4; 32])).await;
    }
    lib.receiving.check().await.unwrap();
    idle(&lib).await;
    let items = row(&lib)["items"].as_array().unwrap().clone();
    let mut why: Vec<(String, String)> = items.iter().map(|i| (s(i, "name").to_string(), s(i, "problem").to_string())).collect();
    why.sort();
    let want = [("a file", "it arrived damaged"), ("liar.txt", "it arrived damaged"), ("missing.txt", "part of it is missing"), ("ok.txt", ""), ("swapped.txt", "it arrived damaged")];
    assert_eq!(why, want.map(|(a, b)| (a.to_string(), b.to_string())));
    assert_eq!(lib.list().iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), ["ok.txt"]);
    assert_eq!(f.messages(&receive_channel(&f).unwrap()), 1, "only the stray message is left");
    assert!(lib.receiving.list().unwrap()["links"][0]["receiving"].is_null());

    // Discord down: the file waits, the reason shows, and turning off warns first
    let p = post_as(&f, &v, "p", sealed(6, 0, 1, 5)).await;
    post_as(&f, &v, LIST_SENDER, list("later.txt", 5, json!([p]), [6; 32])).await;
    f.s().fail_next = vec![500; 4];
    lib.receiving.check().await.unwrap();
    assert!(s(&row(&lib), "problem").contains("500"));
    f.s().fail_next = vec![500; 4];
    assert!(lib.receiving.close(s(&l, "id"), false).await.unwrap_err().to_string().contains("not collected yet"));
    lib.receiving.check().await.unwrap();
    idle(&lib).await;
    assert!(row(&lib)["problem"].is_null() && lib.list().len() == 2);

    // the channel was deleted in Discord
    let ch = receive_channel(&f).unwrap();
    f.s().channels.remove(&ch);
    lib.receiving.check().await.unwrap();
    assert!(s(&row(&lib), "problem").contains("deleted in Discord"));
    lib.receiving.close(s(&l, "id"), false).await.unwrap();
    assert_eq!(lib.receiving.list().unwrap()["links"], json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn unfinished_links_leave_nothing_and_a_new_pc_still_collects() {
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    let lib = owner(&f, &d.path().join("owner"));
    f.s().can_manage_webhooks = false;
    assert!(lib.receiving.create("x", None, 7, None, 0).await.unwrap_err().to_string().contains("Manage Webhooks"));
    assert!(receive_channel(&f).is_none() && lib.folder_list().is_empty());
    f.s().can_manage_webhooks = true;

    let l = lib.receiving.create("Moving house", None, 7, None, 0).await.unwrap();
    let file = write(d.path(), "lease.pdf", &data(1500, 9));
    send(&f, s(&l, "link"), "", "", &[&file]).await.unwrap();
    let saved = lib.receiving.store.export_value();
    lib.close().await;

    let new = owner(&f, &d.path().join("new"));
    assert_eq!(new.receiving.store.merge(&saved), 1);
    assert_eq!(new.receiving.store.merge(&saved), 0);
    assert_eq!(new.receiving.store.export_value(), saved);
    assert_eq!(new.receiving.store.merge(&json!({"x": {"id": "../x"}, "y": 5})), 0);
    new.receiving.check().await.unwrap();
    idle(&new).await;
    assert_eq!(new.list().iter().map(|x| (x.name.as_str(), x.path.as_str())).collect::<Vec<_>>(), [("lease.pdf", "Moving house")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn over_the_api() {
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    let srv = pc(&f, d.path()).await;
    let body = json!({"title": "Homework", "days": 3, "max_bytes": 5_000_000_000u64});
    let (c, v) = srv.json(srv.post("/api/receive").json(&body)).await;
    assert!(c == 400 && s(&v, "detail").contains("needs your Discord bot"), "{v}");
    connect(&srv).await;
    let (c, v) = srv.json(srv.post("/api/receive").json(&body)).await;
    assert_eq!(c, 201, "{v}");
    assert!(v["max_bytes"] == 5_000_000_000u64 && v["count"] == 0);
    let file = write(d.path(), "essay.txt", b"essay");
    send(&f, s(&v, "link"), "", "Kim", &[&file]).await.unwrap();
    let (c, after) = srv.json(srv.post("/api/receive/check")).await;
    assert!(c == 200 && after["links"][0]["count"] == 1 && after["checked_at"].as_f64().unwrap() > 0.0, "{after}");
    assert_eq!(srv.json(srv.get("/api/receive")).await.1["links"][0]["items"][0]["sender"], "Kim");
    let gone = format!("/api/receive/{}", s(&v, "id"));
    assert_eq!(srv.req(reqwest::Method::DELETE, &gone).send().await.unwrap().status(), 204);
    assert_eq!(srv.req(reqwest::Method::DELETE, &gone).send().await.unwrap().status(), 404);
}
