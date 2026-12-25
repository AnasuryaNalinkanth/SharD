//! Index backup and restore on a new PC, the activity log, photos (albums,
//! EXIF dates, duplicates), previews and the updater (ports of
//! test_backup.py, test_activity.py, test_photos.py, test_previews.py,
//! test_updates.py).

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use serde_json::{json, Value};
use shard::crypto::{Keyring, MasterKey};
use shard::library::activity::{ActivityLog, Query};

fn id(v: &Value) -> String {
    v["id"].as_str().unwrap().to_string()
}

fn index_len(f: &FakeDiscord, pcs: &[&Server]) -> usize {
    let ch = index_channel(f);
    let activity: std::collections::HashSet<String> =
        pcs.iter().filter_map(|p| p.state.library().ok()?.backup()?.load_refs().get("__activity__").and_then(|v| v.as_str()).map(String::from)).collect();
    f.s().channels[&ch].iter().filter(|m| !activity.contains(&format!("{ch}:{}", m["id"].as_str().unwrap()))).count()
}

// --- index backup ----------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn new_pc_restores_the_library_with_the_recovery_key() {
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    let pc1 = pc(&f, &d.path().join("pc1")).await;
    connect(&pc1).await;
    let photo = png(640, 480);
    let doc = b"report ".repeat(900);
    let a = upload(&pc1, "holiday.png", &photo, "").await;
    let b = upload(&pc1, "report.txt", &doc, "").await;
    assert_eq!(index_len(&f, &[&pc1]), 2);
    let (_, st) = pc1.json(pc1.get("/api/settings/storage")).await;
    assert!(st["encrypted"] == true && st["backup"] == json!({"backed_up": 2, "pending": 0}), "{st}");
    // entries are encrypted: no names or content in Discord
    for blob in f.s().blobs.values() {
        assert!(!blob.windows(7).any(|w| w == b"holiday") && !blob.windows(7).any(|w| w == b"report "));
    }
    let rk = pc1.json(pc1.get("/api/settings/recovery-key")).await.1["recovery_key"].as_str().unwrap().to_string();
    assert_eq!(pc1.http.get(pc1.url("/api/settings/recovery-key")).send().await.unwrap().status(), 401);

    let pc2 = pc(&f, &d.path().join("pc2")).await; // fresh install, different key
    assert_eq!(connect(&pc2).await["restored"], 0, "it can't read pc1's entries yet");
    assert_eq!(pc2.json(pc2.post("/api/settings/restore").json(&json!({"recovery_key": "nonsense"}))).await.0, 400);
    let (_, r) = pc2.json(pc2.post("/api/settings/restore").json(&json!({"recovery_key": rk}))).await;
    assert!(r["restored"] == 2 && r["unreadable"] == 0, "{r}");
    let (_, files) = pc2.json(pc2.get("/api/files")).await;
    let by: std::collections::HashMap<String, Value> = files.as_array().unwrap().iter().map(|x| (x["name"].as_str().unwrap().to_string(), x.clone())).collect();
    assert!(by["holiday.png"]["has_thumbnail"] == true && by["holiday.png"]["created_at"] == a["created_at"]);
    assert_eq!(pc2.get(&format!("/api/files/{}/content", id(&a))).send().await.unwrap().bytes().await.unwrap().to_vec(), photo);
    assert_eq!(pc2.get(&format!("/api/files/{}/content", id(&b))).send().await.unwrap().bytes().await.unwrap().to_vec(), doc);
    let (_, again) = pc2.json(pc2.post("/api/settings/restore").json(&json!({}))).await;
    assert!(again["restored"] == 0 && again["already_here"] == 2, "restoring twice doesn't duplicate");
    // the activity log came back too, merged
    let (_, act) = pc2.json(pc2.get("/api/activity")).await;
    let texts: Vec<&str> = act["entries"].as_array().unwrap().iter().map(|e| e["text"].as_str().unwrap()).collect();
    assert!(texts[0].starts_with("Restored the file list from Discord: 2 files brought back"), "{texts:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn folders_names_trash_and_deletes_follow_into_the_backup() {
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    let pc1 = pc(&f, &d.path().join("pc1")).await;
    let made_offline = pc1.json(pc1.post("/api/folders").json(&json!({"name": "Made offline"}))).await.1;
    connect(&pc1).await; // connecting catches up on what was made before
    assert_eq!(index_len(&f, &[&pc1]), 1, "the folder table");
    let trip = pc1.json(pc1.post("/api/folders").json(&json!({"name": "Trip"}))).await.1;
    let sub = pc1.json(pc1.post("/api/folders").json(&json!({"name": "Day 1", "parent": id(&trip)}))).await.1;
    let a = upload(&pc1, "a.png", &png(30, 30), &id(&sub)).await;
    let b = upload(&pc1, "b.txt", &vec![b'b'; 2500], "").await;
    pc1.req(reqwest::Method::PATCH, &format!("/api/files/{}", id(&a))).json(&json!({"name": "sunset.png"})).send().await.unwrap();
    pc1.post(&format!("/api/files/{}/trash", id(&b))).send().await.unwrap();
    assert_eq!(index_len(&f, &[&pc1]), 3, "one entry per file plus the folder table; old copies replaced");
    let rk = pc1.state.library().unwrap().keyring().primary().recovery_key();
    let pc2 = pc(&f, &d.path().join("pc2")).await;
    connect(&pc2).await;
    let (_, r) = pc2.json(pc2.post("/api/settings/restore").json(&json!({"recovery_key": rk}))).await;
    assert!(r["restored"] == 2 && r["folders"] == 3, "{r}");
    let mut paths: Vec<String> = pc2.json(pc2.get("/api/folders")).await.1.as_array().unwrap().iter().map(|x| x["path"].as_str().unwrap().to_string()).collect();
    paths.sort();
    assert_eq!(paths, ["Made offline", "Trip", "Trip/Day 1"]);
    let got = pc2.json(pc2.get(&format!("/api/files/{}", id(&a)))).await.1;
    assert!(got["name"] == "sunset.png" && got["path"] == "Trip/Day 1");
    assert_eq!(pc2.json(pc2.get("/api/files?trash=1")).await.1[0]["name"], "b.txt");
    let _ = made_offline;

    // deleting for good removes the entries and the pieces
    let x = upload(&pc1, "x.bin", &vec![b'x'; 2500], &id(&trip)).await;
    let _ = x;
    pc1.post(&format!("/api/folders/{}/trash", id(&trip))).send().await.unwrap();
    pc1.post("/api/trash/empty").send().await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(index_len(&f, &[&pc1, &pc2]), 1, "just the folder table");
    let storage = f.s().guild_channels.iter().find(|c| c["name"] == "shard-storage").unwrap()["id"].as_str().unwrap().to_string();
    assert_eq!(f.messages(&storage), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_backup_does_not_fail_the_upload_and_sync_catches_up() {
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    let p = pc(&f, &d.path().join("pc")).await;
    let local = upload(&p, "local.bin", b"l", "").await;
    let _ = local;
    connect(&p).await;
    let lib = p.state.library().unwrap();
    assert_eq!(lib.backup().unwrap().status(), json!({"backed_up": 0, "pending": 0}), "local files are not backed up");
    // the index is unreachable for one upload: Discord answers 500 to the backup only
    let index = Arc::new(Flaky::new(lib.backup().unwrap().adapter.clone()));
    lib.set_backup(Some(index.clone()));
    index.fail(true);
    upload(&p, "y.bin", &vec![b'y'; 1500], "").await;
    assert_eq!(lib.backup().unwrap().status(), json!({"backed_up": 0, "pending": 1}));
    index.fail(false);
    assert!((1..=2).contains(&lib.backup().unwrap().sync().await));
    assert_eq!(lib.backup().unwrap().status(), json!({"backed_up": 1, "pending": 0}));
}

/// Wraps the index adapter so its puts can fail on demand.
struct Flaky {
    inner: shard::storage::DynStorage,
    failing: std::sync::atomic::AtomicBool,
}

impl Flaky {
    fn new(inner: shard::storage::DynStorage) -> Flaky {
        Flaky { inner, failing: Default::default() }
    }
    fn fail(&self, on: bool) {
        self.failing.store(on, std::sync::atomic::Ordering::SeqCst);
    }
}

impl shard::storage::Storage for Flaky {
    fn caps(&self) -> &shard::storage::Caps {
        self.inner.caps()
    }
    fn put(&self, data: bytes::Bytes) -> futures_util::future::BoxFuture<'_, shard::error::Result<String>> {
        if self.failing.load(std::sync::atomic::Ordering::SeqCst) {
            return Box::pin(async { Err(shard::error::Error::Storage("offline".into())) });
        }
        self.inner.put(data)
    }
    fn get<'a>(&'a self, r: &'a str) -> futures_util::future::BoxFuture<'a, shard::error::Result<bytes::Bytes>> {
        self.inner.get(r)
    }
    fn delete<'a>(&'a self, r: &'a str) -> futures_util::future::BoxFuture<'a, shard::error::Result<()>> {
        self.inner.delete(r)
    }
    fn health(&self) -> futures_util::future::BoxFuture<'_, bool> {
        self.inner.health()
    }
    fn list_refs(&self) -> futures_util::future::BoxFuture<'_, shard::error::Result<Vec<String>>> {
        self.inner.list_refs()
    }
}

// --- activity log --------------------------------------------------------------------------

#[test]
fn activity_entries_are_encrypted_filtered_paged_merged_and_resealed() {
    use base64::Engine;
    let d = tempfile::tempdir().unwrap();
    let kr = Arc::new(Keyring::open(&d.path().join("keys")).unwrap());
    let log = ActivityLog::open(&d.path().join("a"), Some(kr.clone())).unwrap();
    log.record("upload", "Uploaded 'Tax return 2025.pdf' (2 MB)", json!({"files": ["x"]}));
    let raw = std::fs::read(d.path().join("a").join("activity.log")).unwrap();
    let decoded = base64::engine::general_purpose::STANDARD.decode(raw.trim_ascii()).unwrap();
    assert!(!raw.windows(10).any(|w| w == b"Tax return") && !decoded.windows(10).any(|w| w == b"Tax return"));
    assert!(decoded.starts_with(&[b"SHDA1".as_slice(), kr.primary().key_id.as_bytes()].concat()));
    let q = log.query(&Query { limit: 500, ..Default::default() });
    assert!(q["entries"][0]["text"] == "Uploaded 'Tax return 2025.pdf' (2 MB)" && q["entries"][0]["category"] == "files");
    let other = ActivityLog::open(&d.path().join("a"), Some(Arc::new(Keyring::open(&d.path().join("other-keys")).unwrap()))).unwrap();
    let out = other.query(&Query { limit: 500, ..Default::default() });
    assert!(out["entries"] == json!([]) && out["unreadable"] == 1, "another PC without the key can't read it");

    log.record("share_created", "Shared 'Trip photos' with a password, expires Dec 5", json!({}));
    log.record("sign_in", "Signed in with Discord as Ana", json!({}));
    let types = |q: Query| -> Vec<String> { log.query(&Query { limit: 500, ..q })["entries"].as_array().unwrap().iter().map(|e| e["type"].as_str().unwrap().to_string()).collect() };
    assert_eq!(types(Query::default()), ["sign_in", "share_created", "upload"]);
    assert_eq!(types(Query { categories: ["sharing".into(), "account".into()].into(), ..Default::default() }), ["sign_in", "share_created"]);
    assert_eq!(types(Query { types: ["upload".into()].into(), ..Default::default() }), ["upload"]);
    assert_eq!(types(Query { q: "trip".into(), ..Default::default() }), ["share_created"]);
    let page = log.query(&Query { limit: 1, ..Default::default() });
    assert!(page["more"] == true && page["total"] == 3);
    let before = page["entries"][0]["at"].as_f64().unwrap();
    assert_eq!(types(Query { before: Some(before), ..Default::default() }).len(), 2);
    assert!(log.record("made_up", "x", json!({})).is_none());

    let b = ActivityLog::open(&d.path().join("b"), Some(kr.clone())).unwrap();
    b.record("upload", "two", json!({}));
    assert_eq!(log.merge(&b.export()), 1);
    assert_eq!(log.merge(&b.export()), 0, "nothing twice");
    let new = kr.add(MasterKey::generate()).unwrap();
    assert_eq!(log.reseal(&new), 4);
    assert_eq!(log.sealed_with(), [new.key_id.clone()].into_iter().collect());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_api_logs_file_actions_in_plain_language() {
    std::env::set_var("CHUNK_SIZE_BYTES", "1000");
    std::env::set_var("LOCAL_OBJECT_LIMIT_BYTES", "2000");
    let d = tempfile::tempdir().unwrap();
    let st = signed_in(d.path(), shard::storage::discord::Net::new("http://127.0.0.1:9")).await;
    let s = serve(st.clone(), None).await;
    let lib = st.library().unwrap();
    lib.transfers.start();
    let f = upload(&s, "Trip.jpg", &vec![b'x'; 1500], "").await;
    s.get(&format!("/api/files/{}/content?download=1", id(&f))).send().await.unwrap().bytes().await.unwrap();
    s.post(&format!("/api/files/{}/trash", id(&f))).send().await.unwrap();
    s.post(&format!("/api/files/{}/restore", id(&f))).send().await.unwrap();
    let g = upload(&s, "b.txt", &vec![b'y'; 10], "").await;
    s.post("/api/bulk").json(&json!({"action": "trash", "files": [id(&f), id(&g)]})).send().await.unwrap();
    s.post("/api/trash/empty").send().await.unwrap();
    let (_, out) = s.json(s.get("/api/activity")).await;
    let texts: Vec<&str> = out["entries"].as_array().unwrap().iter().map(|e| e["text"].as_str().unwrap()).collect();
    assert_eq!(
        texts,
        [
            "Emptied the trash: 2 files deleted for good",
            "Moved 2 files to the trash",
            "Uploaded 'b.txt' (10 bytes)",
            "Restored 'Trip.jpg' from the trash",
            "Moved 'Trip.jpg' to the trash",
            "Downloaded 'Trip.jpg' (1.5 KB)",
            "Uploaded 'Trip.jpg' (1.5 KB)",
        ]
    );
    assert_eq!(out["categories"][0], "account");
    let (_, only) = s.json(s.get("/api/activity?type=upload,download")).await;
    let kinds: std::collections::HashSet<&str> = only["entries"].as_array().unwrap().iter().map(|e| e["type"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["upload", "download"].into_iter().collect());
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    assert_eq!(s.json(s.get(&format!("/api/activity?since={today}&until={today}"))).await.1["entries"].as_array().unwrap().len(), 7);
    assert_eq!(s.json(s.get("/api/activity?since=2001-01-01&until=2001-01-02")).await.1["entries"], json!([]));
    assert_eq!(s.get("/api/activity?type=nope").send().await.unwrap().status(), 400);
    assert_eq!(s.get("/api/activity?since=yesterday").send().await.unwrap().status(), 400);

    // background uploads are logged, folder-sync uploads are not
    let (jid, tmp) = lib.transfers.new_upload_path();
    std::fs::write(&tmp, b"synced").unwrap();
    lib.transfers.upload(&jid, &tmp, "synced.bin", 6, "", "sync").unwrap();
    assert!(lib.transfers.wait_idle(Duration::from_secs(10)).await);
    assert!(!lib.activity.entries().iter().any(|e| e["text"].as_str().unwrap().contains("synced.bin")));
}

// --- photos ------------------------------------------------------------------------------------

fn blocks(seed: u64, w: u32, h: u32, jpeg: Option<u8>) -> Vec<u8> {
    // a 9x8 grid of distinct grey levels, scaled up: a stable perceptual hash
    let mut levels: Vec<u8> = (0..86u32).map(|i| (i * 3) as u8).collect();
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    for i in (1..levels.len()).rev() {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        levels.swap(i, (x % (i as u64 + 1)) as usize);
    }
    let img = image::RgbImage::from_fn(w, h, |px, py| {
        let (cx, cy) = (px * 9 / w, py * 8 / h);
        let l = levels[(cy * 9 + cx) as usize];
        image::Rgb([l, l, l])
    });
    let mut out = std::io::Cursor::new(Vec::new());
    match jpeg {
        Some(q) => image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, q).encode_image(&img).unwrap(),
        None => img.write_to(&mut out, image::ImageFormat::Png).unwrap(),
    }
    out.into_inner()
}

/// A JPEG with an EXIF date (IFD0 DateTime, or DateTimeOriginal + offset).
fn jpeg_taken(when: &str, offset: Option<&str>) -> Vec<u8> {
    let img = image::RgbImage::from_pixel(64, 48, image::Rgb([90, 120, 200]));
    let mut jpg = std::io::Cursor::new(Vec::new());
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpg, 90).encode_image(&img).unwrap();
    let jpg = jpg.into_inner();
    let ascii = |s: &str| [s.as_bytes(), &[0]].concat();
    let mut tiff = b"II\x2a\x00\x08\x00\x00\x00".to_vec();
    let entry = |tag: u16, ty: u16, count: u32, val: u32| [tag.to_le_bytes().as_slice(), &ty.to_le_bytes(), &count.to_le_bytes(), &val.to_le_bytes()].concat();
    match offset {
        None => {
            let d = ascii(when);
            let data_at = 8 + 2 + 12 + 4;
            tiff.extend_from_slice(&1u16.to_le_bytes());
            tiff.extend(entry(0x0132, 2, d.len() as u32, data_at));
            tiff.extend_from_slice(&0u32.to_le_bytes());
            tiff.extend(d);
        }
        Some(o) => {
            let (d, off) = (ascii(when), ascii(o));
            let sub_at = 8 + 2 + 12 + 4;
            let data_at = sub_at + 2 + 24 + 4;
            tiff.extend_from_slice(&1u16.to_le_bytes());
            tiff.extend(entry(0x8769, 4, 1, sub_at));
            tiff.extend_from_slice(&0u32.to_le_bytes());
            tiff.extend_from_slice(&2u16.to_le_bytes());
            tiff.extend(entry(0x9003, 2, d.len() as u32, data_at));
            tiff.extend(entry(0x9011, 2, off.len() as u32, data_at + d.len() as u32));
            tiff.extend_from_slice(&0u32.to_le_bytes());
            tiff.extend(d);
            tiff.extend(off);
        }
    }
    let mut app1 = b"Exif\0\0".to_vec();
    app1.extend(tiff);
    let mut out = jpg[..2].to_vec();
    out.extend_from_slice(&[0xFF, 0xE1]);
    out.extend_from_slice(&((app1.len() + 2) as u16).to_be_bytes());
    out.extend(app1);
    out.extend_from_slice(&jpg[2..]);
    out
}

async fn app() -> (tempfile::TempDir, Server) {
    std::env::set_var("CHUNK_SIZE_BYTES", "1000");
    std::env::set_var("LOCAL_OBJECT_LIMIT_BYTES", "2000");
    let d = tempfile::tempdir().unwrap();
    let st = signed_in(d.path(), shard::storage::discord::Net::new("http://127.0.0.1:9")).await;
    let s = serve(st, None).await;
    (d, s)
}

#[tokio::test(flavor = "multi_thread")]
async fn albums_lifecycle_and_bad_requests() {
    let (_d, s) = app().await;
    let a = upload(&s, "a.png", &png(40, 30), "").await;
    let b = upload(&s, "b.png", &png(30, 40), "").await;
    let c = upload(&s, "c.png", &png(20, 20), "").await;
    let (code, album) = s.json(s.post("/api/albums").json(&json!({"name": "Holiday", "files": [id(&a), id(&b)]}))).await;
    assert_eq!(code, 201, "{album}");
    assert_eq!((album["name"].clone(), album["count"].clone(), album["cover"].clone()), (json!("Holiday"), json!(2), b["id"].clone()));
    let aid = id(&album);
    let (_, r) = s.json(s.post(&format!("/api/albums/{aid}/files")).json(&json!({"add": [id(&c), id(&a)], "remove": [id(&b)]}))).await;
    assert_eq!(r["files"].as_array().unwrap().iter().map(|f| f["name"].clone()).collect::<Vec<_>>(), [json!("a.png"), json!("c.png")]);
    assert_eq!(s.json(s.req(reqwest::Method::PATCH, &format!("/api/albums/{aid}")).json(&json!({"name": "Trip"}))).await.1["name"], "Trip");
    s.post(&format!("/api/files/{}/trash", id(&a))).send().await.unwrap();
    assert_eq!(s.json(s.get(&format!("/api/albums/{aid}"))).await.1["count"], 1, "trashed photos hidden");
    s.post(&format!("/api/files/{}/restore", id(&a))).send().await.unwrap();
    s.req(reqwest::Method::DELETE, &format!("/api/files/{}", id(&c))).send().await.unwrap();
    assert_eq!(s.json(s.get(&format!("/api/albums/{aid}"))).await.1["files"].as_array().unwrap().len(), 1, "deleted ones leave");
    assert_eq!(s.req(reqwest::Method::DELETE, &format!("/api/albums/{aid}")).send().await.unwrap().status(), 204);
    assert_eq!(s.get(&format!("/api/albums/{aid}")).send().await.unwrap().status(), 404);
    assert_eq!(s.get(&format!("/api/files/{}", id(&a))).send().await.unwrap().status(), 200);

    assert_eq!(s.json(s.post("/api/albums").json(&json!({"name": "x", "files": ["f".repeat(32)]}))).await.0, 404);
    assert_eq!(s.json(s.post("/api/albums").json(&json!({"name": "x", "files": ["../etc"]}))).await.0, 400);
    assert_eq!(s.json(s.post(&format!("/api/albums/{}/files", "e".repeat(32))).json(&json!({"add": []}))).await.0, 404);
    let v1 = upload(&s, "v.png", &png(10, 10), "").await;
    let aid = id(&s.json(s.post("/api/albums").json(&json!({"name": "A", "files": [id(&v1)]}))).await.1);
    let v2 = upload(&s, "v.png", &png(12, 12), "").await; // v1 becomes an older version
    assert_eq!(s.json(s.post("/api/albums").json(&json!({"name": "x", "files": [id(&v1)]}))).await.0, 400);
    assert_eq!(s.json(s.get(&format!("/api/albums/{aid}"))).await.1["files"][0]["id"], v2["id"], "the album follows the new version");
}

#[tokio::test(flavor = "multi_thread")]
async fn date_taken_from_exif() {
    use chrono::TimeZone;
    let (_d, s) = app().await;
    let f = upload(&s, "shot.jpg", &jpeg_taken("2020:05:17 10:30:00", None), "").await;
    let want = chrono::Local.with_ymd_and_hms(2020, 5, 17, 10, 30, 0).unwrap().timestamp() as f64;
    assert_eq!(shard::util::parse_iso(f["taken_at"].as_str().unwrap()).unwrap(), want);
    let g = upload(&s, "shot2.jpg", &jpeg_taken("2019:12:31 23:00:00", Some("+05:30")), "").await;
    assert_eq!(g["taken_at"], "2019-12-31T17:30:00+00:00");
    assert!(upload(&s, "plain.png", &png(20, 20), "").await["taken_at"].is_null());
    assert!(upload(&s, "bad.jpg", &jpeg_taken("not a date", None), "").await["taken_at"].is_null());
}

#[tokio::test(flavor = "multi_thread")]
async fn duplicates_identical_and_similar() {
    let (_d, s) = app().await;
    let same = blocks(1, 360, 320, None);
    let a = upload(&s, "a.png", &same, "").await;
    let folder = s.json(s.post("/api/folders").json(&json!({"name": "F"}))).await.1;
    let b = upload(&s, "copy of a.png", &same, &id(&folder)).await;
    let c = upload(&s, "small.jpg", &blocks(2, 180, 160, Some(70)), "").await;
    let dd = upload(&s, "big.png", &blocks(2, 360, 320, None), "").await;
    upload(&s, "other.png", &blocks(3, 360, 320, None), "").await;
    upload(&s, "flat1.png", &image_flat(50), "").await;
    upload(&s, "flat2.png", &image_flat(60), "").await; // one colour: never called similar
    upload(&s, "x.txt", b"same", "").await;
    upload(&s, "y.txt", b"same", "").await; // not media: left out by default
    let (_, groups) = s.json(s.get("/api/duplicates")).await;
    let mut got: Vec<(String, Vec<String>)> = groups
        .as_array()
        .unwrap()
        .iter()
        .map(|g| {
            let mut ids: Vec<String> = g["files"].as_array().unwrap().iter().map(id).collect();
            ids.sort();
            (g["reason"].as_str().unwrap().to_string(), ids)
        })
        .collect();
    got.sort();
    let mut ab = vec![id(&a), id(&b)];
    ab.sort();
    let mut cd = vec![id(&c), id(&dd)];
    cd.sort();
    assert_eq!(got, [("identical".to_string(), ab), ("similar".to_string(), cd)]);
    assert_eq!(s.json(s.get("/api/duplicates?media=0")).await.1.as_array().unwrap().len(), 3);
}

fn image_flat(n: u32) -> Vec<u8> {
    let img = image::RgbImage::from_pixel(n, n, image::Rgb([63, 74, 232]));
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

#[tokio::test(flavor = "multi_thread")]
async fn new_pc_gets_albums_stars_versions_and_dates() {
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    let pc1 = pc(&f, &d.path().join("pc1")).await;
    connect(&pc1).await;
    let v1 = upload(&pc1, "p.jpg", &jpeg_taken("2021:01:02 03:04:05", None), "").await;
    let v2 = upload(&pc1, "p.jpg", &jpeg_taken("2021:06:07 08:09:10", None), "").await;
    pc1.post(&format!("/api/files/{}/star", id(&v2))).json(&json!({"starred": true})).send().await.unwrap();
    let aid = id(&pc1.json(pc1.post("/api/albums").json(&json!({"name": "Best", "files": [id(&v2)]}))).await.1);
    let rk = pc1.json(pc1.get("/api/settings/recovery-key")).await.1["recovery_key"].as_str().unwrap().to_string();
    let pc2 = pc(&f, &d.path().join("pc2")).await;
    connect(&pc2).await;
    let (_, r) = pc2.json(pc2.post("/api/settings/restore").json(&json!({"recovery_key": rk}))).await;
    assert!(r["restored"] == 2 && r["albums"] == 1, "{r}");
    let cur = pc2.json(pc2.get(&format!("/api/files/{}", id(&v2)))).await.1;
    assert!(cur["starred"] == true && cur["versions"] == 1 && cur["taken_at"] == v2["taken_at"], "{cur}");
    assert_eq!(pc2.json(pc2.get(&format!("/api/files/{}/versions", id(&v2)))).await.1[0]["id"], v1["id"]);
    assert_eq!(pc2.json(pc2.get(&format!("/api/albums/{aid}"))).await.1["files"][0]["id"], v2["id"]);
}

// --- previews --------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn ranges_fetch_only_covering_pieces_and_the_cache_serves_repeats() {
    let d = tempfile::tempdir().unwrap();
    let local = Arc::new(shard::storage::local::LocalStorage::new(&d.path().join("s"), CAP).unwrap());
    let lib = library_on(d.path(), local.clone(), FAST);
    let bytes = data(4321, 3);
    let info = lib.add(&write(d.path(), "clip.mp4", &bytes), "clip.mp4", "").await.unwrap();
    let gets = || local.get_calls.load(std::sync::atomic::Ordering::SeqCst);
    let before = gets();
    let r = lib.reader(&info.id).unwrap();
    r.warm(2500);
    let piece = r.piece(2).await.unwrap();
    assert_eq!(&piece[500..601], &bytes[2500..2601]);
    tokio::time::sleep(Duration::from_millis(200)).await; // let the read-ahead finish
    assert_eq!(gets() - before, 3, "piece 2, piece 3 read ahead and the last piece warmed; never 0 or 1");
    let before = gets();
    let again = lib.reader(&info.id).unwrap().piece(2).await.unwrap();
    assert_eq!(again, piece);
    assert_eq!(gets(), before, "served from the cache");
    lib.delete(&info.id).await.unwrap();
    assert_eq!(lib.chunk_cache.len_bytes(), 0, "deleting clears cached pieces");

    let cache = shard::engine::streaming::ChunkCache::new(2500);
    for i in 0..5u64 {
        cache.get(("f".into(), i), async move { Ok(bytes::Bytes::from(vec![i as u8; 1000])) }).await.unwrap();
    }
    assert_eq!(cache.len_bytes(), 2000, "bounded by bytes");
}

#[tokio::test(flavor = "multi_thread")]
async fn viewer_made_thumbnails() {
    let (_d, s) = app().await;
    let video = upload(&s, "clip.mp4", &data(4321, 4), "").await;
    assert_eq!(video["has_thumbnail"], false);
    let jpeg = {
        let img = image::RgbImage::from_pixel(1280, 720, image::Rgb([10, 200, 30]));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Jpeg).unwrap();
        out.into_inner()
    };
    let put = |fid: String, body: Vec<u8>| s.req(reqwest::Method::PUT, &format!("/api/files/{fid}/thumbnail")).header("Content-Type", "image/jpeg").body(body).send();
    assert_eq!(put(id(&video), jpeg.clone()).await.unwrap().status(), 204);
    assert_eq!(s.json(s.get(&format!("/api/files/{}", id(&video)))).await.1["has_thumbnail"], true);
    let t = s.get(&format!("/api/files/{}/thumbnail", id(&video))).send().await.unwrap().bytes().await.unwrap();
    assert_eq!(image::guess_format(&t).unwrap(), image::ImageFormat::WebP);
    let pdf = upload(&s, "doc.pdf", b"%PDF", "").await;
    assert_eq!(put(id(&pdf), b"not an image".to_vec()).await.unwrap().status(), 400);
    let other = upload(&s, "data.bin", b"x", "").await;
    assert_eq!(put(id(&other), jpeg).await.unwrap().status(), 400);
    assert_eq!(put(id(&pdf), vec![0xff; 5 * 1024 * 1024 + 1]).await.unwrap().status(), 413);
}

// --- updates --------------------------------------------------------------------------------------

async fn fake_github(tag: &str, digest: Option<String>, body: Vec<u8>, status: u16) -> String {
    use axum::routing::get;
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let size = body.len();
    let digest = digest.unwrap_or_else(|| format!("sha256:{}", shard::util::sha256_hex(&body)));
    let release = json!({"tag_name": tag, "body": "Fixes", "html_url": format!("https://github.com/AnasuryaNalinkanth/SharD/releases/tag/{tag}"),
                         "assets": [{"name": "SharD.exe", "size": size, "digest": digest, "browser_download_url": format!("{base}/download/SharD.exe")}]});
    let b2 = base.clone();
    let app = axum::Router::new()
        .route("/latest", get(move || async move { if status == 200 { (axum::http::StatusCode::OK, axum::Json(release)).into_response_parts() } else { (axum::http::StatusCode::from_u16(status).unwrap(), axum::Json(json!({}))).into_response_parts() } }))
        .route("/download/SharD.exe", get(move || async move { axum::response::Redirect::temporary(&format!("{b2}/cdn/SharD.exe")) }))
        .route("/cdn/SharD.exe", get(move || async move { body.clone() }));
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    base
}

trait Parts {
    fn into_response_parts(self) -> axum::response::Response;
}
impl<T: axum::response::IntoResponse> Parts for T {
    fn into_response_parts(self) -> axum::response::Response {
        self.into_response()
    }
}

fn updater(base: &str, current: &str, exe: Option<std::path::PathBuf>, restarted: Arc<std::sync::Mutex<Vec<shard::updates::Relaunch>>>) -> shard::updates::Updater {
    let mut u = shard::updates::Updater::new(current, exe);
    u.api_latest = format!("{base}/latest");
    u.download_hosts = vec!["127.0.0.1".into()];
    u.require_https = false;
    u.mac = false; // the Windows layouts, on every system; the Mac one has its own test
    *u.restart.lock().unwrap() = Some(Box::new(move |how: &shard::updates::Relaunch| restarted.lock().unwrap().push(how.clone())));
    u
}

#[tokio::test(flavor = "multi_thread")]
async fn updates_check_install_and_refuse_bad_downloads() {
    let new_exe = b"MZ new SharD build".repeat(100);
    let d = tempfile::tempdir().unwrap();
    let exe = write(&d.path().join("app"), "SharD.exe", b"MZ old build");
    let restarted = Arc::new(std::sync::Mutex::new(vec![]));
    let gh = fake_github("v0.6.0", None, new_exe.clone(), 200).await;
    let info = updater(&gh, "0.5.0", Some(exe.clone()), restarted.clone()).check(false).await.unwrap();
    assert!(info["update_available"] == true && info["can_install"] == true && info["latest"] == "0.6.0");
    assert_eq!(updater(&gh, "0.6.0", Some(exe.clone()), restarted.clone()).check(false).await.unwrap()["update_available"], false);
    assert_eq!(updater(&gh, "0.7.0", Some(exe.clone()), restarted.clone()).check(false).await.unwrap()["update_available"], false);
    let src = updater(&gh, "0.5.0", None, restarted.clone()).check(false).await.unwrap();
    assert!(src["update_available"] == true && src["can_install"] == false);
    let none = fake_github("v0.6.0", None, vec![], 404).await;
    assert!(updater(&none, "0.5.0", Some(exe.clone()), restarted.clone()).check(false).await.unwrap_err().to_string().contains("No SharD releases"));

    // refused: bad checksum, no checksum
    let tampered = [new_exe[..new_exe.len() - 1].to_vec(), b"X".to_vec()].concat();
    for (digest, body) in [(format!("sha256:{}", shard::util::sha256_hex(&new_exe)), tampered), (String::new(), new_exe.clone())] {
        let bad = fake_github("v0.6.0", Some(digest), body, 200).await;
        let e = updater(&bad, "0.5.0", Some(exe.clone()), restarted.clone()).install().await.unwrap_err();
        assert!(e.to_string().contains("checksum"), "{e}");
        assert_eq!(std::fs::read(&exe).unwrap(), b"MZ old build");
        assert!(!exe.with_file_name(".SharD-update.part").exists());
    }
    // refused: a download host that isn't GitHub
    let mut strict = updater(&gh, "0.5.0", Some(exe.clone()), restarted.clone());
    strict.download_hosts = vec!["github.com".into()];
    assert!(strict.install().await.unwrap_err().to_string().contains("Unexpected download"));
    assert!(restarted.lock().unwrap().is_empty());

    // installed: verified, swapped, restarted
    let u = updater(&gh, "0.5.0", Some(exe.clone()), restarted.clone());
    assert_eq!(u.install().await.unwrap(), json!({"installed": "0.6.0"}));
    assert_eq!(std::fs::read(&exe).unwrap(), new_exe);
    assert_eq!(*restarted.lock().unwrap(), vec![shard::updates::Relaunch::Exe(exe.clone())]);
    assert_eq!(std::fs::read(exe.with_file_name("SharD.old.exe")).unwrap(), b"MZ old build");
    shard::updates::remove_old_exe(Some(&exe));
    assert!(!exe.with_file_name("SharD.old.exe").exists());
    assert!(updater(&gh, "0.6.0", Some(exe.clone()), restarted.clone()).install().await.unwrap_err().to_string().contains("latest"));
}


/// A fake GitHub release with these assets, each served at /cdn/<name>.
async fn fake_release(tag: &str, assets: Vec<(&'static str, Vec<u8>)>) -> String {
    use axum::routing::get;
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let list: Vec<Value> = assets
        .iter()
        .map(|(n, b)| json!({"name": n, "size": b.len(), "digest": format!("sha256:{}", shard::util::sha256_hex(b)), "browser_download_url": format!("{base}/cdn/{n}")}))
        .collect();
    let release = json!({"tag_name": tag, "body": "", "html_url": "https://github.com/AnasuryaNalinkanth/SharD/releases", "assets": list});
    let mut app = axum::Router::new().route("/latest", get(move || async move { axum::Json(release) }));
    for (n, b) in assets {
        app = app.route(&format!("/cdn/{n}"), get(move || async move { b.clone() }));
    }
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    base
}

#[tokio::test(flavor = "multi_thread")]
async fn updates_installed_copies_run_the_setup() {
    use shard::updates::{Relaunch, SETUP_ARGS_SILENT, SETUP_ARGS_WIZARD, SETUP_FILE};
    let (setup, exe_body) = (b"MZ setup wizard".repeat(50), b"MZ new exe".repeat(50));
    let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();

    // installed (unins000.exe next to SharD.exe): the setup, run silently; SharD.exe untouched
    let d = tempfile::tempdir().unwrap();
    let exe = write(&d.path().join("app"), "SharD.exe", b"MZ old build");
    write(&d.path().join("app"), "unins000.exe", b"MZ uninstaller");
    let both = fake_release("v0.8.0", vec![("SharD.exe", exe_body.clone()), ("SharD-Setup.exe", setup.clone())]).await;
    let restarted = Arc::new(std::sync::Mutex::new(vec![]));
    let u = updater(&both, "0.7.0", Some(exe.clone()), restarted.clone());
    assert!(u.installed);
    assert_eq!(u.check(false).await.unwrap()["can_install"], true);
    u.install().await.unwrap();
    let staged = exe.with_file_name(SETUP_FILE);
    assert_eq!(*restarted.lock().unwrap(), vec![Relaunch::Setup(staged.clone(), args(&SETUP_ARGS_SILENT))]);
    assert_eq!(std::fs::read(&staged).unwrap(), setup);
    assert_eq!(std::fs::read(&exe).unwrap(), b"MZ old build");
    assert!(!exe.with_file_name("SharD.old.exe").exists() && !exe.with_file_name(".SharD-update.part").exists());
    shard::updates::remove_old_exe(Some(&exe));
    assert!(!staged.exists(), "the next start removes the used setup");

    // installed, but the release only has a bare exe: refused, nothing changes
    let exe_only = fake_release("v0.8.0", vec![("SharD.exe", exe_body.clone())]).await;
    let e = updater(&exe_only, "0.7.0", Some(exe.clone()), restarted.clone()).install().await.unwrap_err();
    assert!(e.to_string().contains("SharD-Setup.exe"), "{e}");
    assert_eq!(std::fs::read(&exe).unwrap(), b"MZ old build");

    // portable copy, release with only the setup: the wizard moves it to the installed layout
    let p = tempfile::tempdir().unwrap();
    let pexe = write(p.path(), "SharD.exe", b"MZ portable");
    let setup_only = fake_release("v0.8.0", vec![("SharD-Setup.exe", setup.clone())]).await;
    let r2 = Arc::new(std::sync::Mutex::new(vec![]));
    let u = updater(&setup_only, "0.7.0", Some(pexe.clone()), r2.clone());
    assert!(!u.installed);
    u.install().await.unwrap();
    assert_eq!(*r2.lock().unwrap(), vec![Relaunch::Setup(pexe.with_file_name(SETUP_FILE), args(&SETUP_ARGS_WIZARD))]);
    assert_eq!(std::fs::read(&pexe).unwrap(), b"MZ portable");

    // portable copy, release with both: the bare exe is swapped in as before
    let r3 = Arc::new(std::sync::Mutex::new(vec![]));
    updater(&both, "0.7.0", Some(pexe.clone()), r3.clone()).install().await.unwrap();
    assert_eq!(*r3.lock().unwrap(), vec![Relaunch::Exe(pexe.clone())]);
    assert_eq!(std::fs::read(&pexe).unwrap(), exe_body);
}

/// A real, signed little SharD.app replaced by a newer one from a release zip.
#[tokio::test(flavor = "multi_thread")]
async fn updates_on_android_link_to_the_apk() {
    let android = |base: &str| {
        let mut u = updater(base, "0.13.0", None, Arc::new(std::sync::Mutex::new(vec![])));
        u.phone = Some(shard::updates::ANDROID_ASSET);
        u
    };
    // a release without an Android download isn't offered
    let desktop = fake_release("v0.14.0", vec![("SharD-Setup.exe", b"MZ".to_vec())]).await;
    assert_eq!(android(&desktop).check(false).await.unwrap()["update_available"], false);
    let release = fake_release("v0.14.0", vec![("SharD-Setup.exe", b"MZ".to_vec()), (shard::updates::ANDROID_ASSET, b"PK".to_vec())]).await;
    let info = android(&release).check(false).await.unwrap();
    assert!(info["update_available"] == true && info["can_install"] == false);
    assert!(info["url"].as_str().unwrap().ends_with("/SharD-Android.apk"), "{info}");
}

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread")]
async fn updates_on_a_mac_swap_the_app() {
    use shard::updates::{Relaunch, MAC_ASSET, MAC_OLD, MAC_STAGE};
    let run = |cmd: &str, args: &[&std::ffi::OsStr]| assert!(std::process::Command::new(cmd).args(args).status().unwrap().success(), "{cmd}");
    let make_app = |dir: &std::path::Path, says: &str| {
        let app = dir.join("SharD.app");
        write(&app.join("Contents"), "Info.plist", format!("<plist version=\"1.0\"><dict><key>CFBundleExecutable</key><string>SharD</string><key>CFBundleIdentifier</key><string>test.shard</string><key>CFBundleVersion</key><string>{says}</string></dict></plist>").as_bytes());
        // any real program will do as the main one
        std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        std::fs::copy("/usr/bin/true", app.join("Contents/MacOS/SharD")).unwrap();
        run("/usr/bin/codesign", &["--force".as_ref(), "-s".as_ref(), "-".as_ref(), app.as_os_str()]);
        app
    };
    let version = |app: &std::path::Path| std::fs::read_to_string(app.join("Contents/Info.plist")).unwrap();
    let zip = |app: &std::path::Path| {
        let z = app.with_file_name("a.zip");
        run("/usr/bin/ditto", &["-c".as_ref(), "-k".as_ref(), "--keepParent".as_ref(), app.as_os_str(), z.as_os_str()]);
        std::fs::read(z).unwrap()
    };
    let (d, n) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let app = make_app(d.path(), "old");
    let new = make_app(n.path(), "new");
    let good = zip(&new);
    let restarted = Arc::new(std::sync::Mutex::new(vec![]));
    let mac = |base: &str| {
        let mut u = updater(base, "0.11.0", Some(app.clone()), restarted.clone());
        u.mac = true;
        u
    };

    // a release without a Mac download isn't offered
    let windows = fake_release("v0.13.0", vec![("SharD-Setup.exe", b"MZ".to_vec())]).await;
    assert_eq!(mac(&windows).check(false).await.unwrap()["update_available"], false);

    // changed after signing: refused, the old app stays
    std::fs::write(new.join("Contents/Info.plist"), version(&new).replace("new", "bad")).unwrap();
    let broken = fake_release("v0.13.0", vec![(MAC_ASSET, zip(&new))]).await;
    let e = mac(&broken).install().await.unwrap_err();
    assert!(e.to_string().contains("damaged"), "{e}");
    assert!(version(&app).contains("old") && restarted.lock().unwrap().is_empty());

    let release = fake_release("v0.13.0", vec![("SharD-Setup.exe", b"MZ".to_vec()), (MAC_ASSET, good)]).await;
    assert_eq!(mac(&release).check(false).await.unwrap()["can_install"], true);
    mac(&release).install().await.unwrap();
    assert!(version(&app).contains("new"));
    assert_eq!(*restarted.lock().unwrap(), vec![Relaunch::App(app.clone())]);
    assert!(app.with_file_name(MAC_OLD).exists() && !app.with_file_name(MAC_STAGE).exists());
    shard::updates::remove_old_exe(Some(&app));
    assert!(!app.with_file_name(MAC_OLD).exists());
}

#[test]
fn apps_are_never_opened_for_installation() {
    use shard::library::may_open_elsewhere;
    for name in ["game.apk", "Game.APK", "holiday.jpg.apk", "game.xapk", "game.apks", "game.ipa"] {
        assert!(may_open_elsewhere(name, "other", true).is_err(), "{name}");
        assert!(may_open_elsewhere(name, "image", false).is_err(), "{name}");
    }
    assert!(may_open_elsewhere("letter.docx", "other", true).is_ok());
    assert!(may_open_elsewhere("letter.docx", "other", false).is_err());
    assert!(may_open_elsewhere("clip.avi", "video", false).is_ok());
}
