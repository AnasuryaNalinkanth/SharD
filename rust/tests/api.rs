//! The local HTTP API end to end (ports of test_api.py, test_file_management.py
//! and test_drive_extras.py), over a real socket with reqwest.

mod common;

use common::*;
use serde_json::{json, Value};

async fn app() -> (tempfile::TempDir, Server) {
    std::env::set_var("CHUNK_SIZE_BYTES", "1000");
    std::env::set_var("LOCAL_OBJECT_LIMIT_BYTES", "2000");
    let d = tempfile::tempdir().unwrap();
    let st = signed_in(d.path(), shard::storage::discord::Net::new("http://127.0.0.1:9")).await;
    let srv = serve(st, None).await;
    (d, srv)
}

async fn up(s: &Server, name: &str, body: &[u8], folder: &str) -> Value {
    let r = s.http.post(s.url(&format!("/api/files?name={}&folder={folder}", shard::app::oauth::urlencode(name)))).header("X-SharD-Token", APP_TOKEN).body(body.to_vec()).send().await.unwrap();
    assert_eq!(r.status(), 201, "{}", r.text().await.unwrap());
    r.json().await.unwrap()
}

async fn mkdir(s: &Server, name: &str, parent: &str) -> Value {
    let (c, v) = s.json(s.post("/api/folders").json(&json!({"name": name, "parent": parent}))).await;
    assert_eq!(c, 201, "{v}");
    v
}

async fn names(s: &Server, q: &str) -> Vec<String> {
    let (c, v) = s.json(s.get(&format!("/api/files{q}"))).await;
    assert_eq!(c, 200, "{v}");
    let mut n: Vec<String> = v.as_array().unwrap().iter().map(|f| f["name"].as_str().unwrap().to_string()).collect();
    n.sort();
    n
}

fn id(v: &Value) -> String {
    v["id"].as_str().unwrap().to_string()
}

fn lib(s: &Server) -> std::sync::Arc<shard::library::Library> {
    s.state.library().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn token_required() {
    let (_d, s) = app().await;
    assert_eq!(s.http.get(s.url("/api/files")).send().await.unwrap().status(), 401);
    assert_eq!(s.http.get(s.url("/api/files")).header("X-SharD-Token", "wrong".repeat(8)).send().await.unwrap().status(), 401);
    assert_eq!(s.json(s.get("/api/files")).await, (200, json!([])));
    assert_eq!(s.http.get(s.url(&format!("/api/files?t={APP_TOKEN}"))).send().await.unwrap().status(), 200);
    let r = s.http.get(s.url("/")).send().await.unwrap();
    assert_eq!(r.headers()["x-content-type-options"], "nosniff");
    assert_eq!(r.headers()["referrer-policy"], "no-referrer");
}

#[tokio::test(flavor = "multi_thread")]
async fn upload_list_content_check_delete() {
    let (d, s) = app().await;
    let bytes = data(4321, 7);
    let info = up(&s, "report.pdf", &bytes, "").await;
    assert_eq!((info["name"].clone(), info["size"].clone(), info["chunks"].clone(), info["kind"].clone()), (json!("report.pdf"), json!(4321), json!(5), json!("document")));
    assert_eq!(info["has_thumbnail"], false);
    let (_, list) = s.json(s.get("/api/files")).await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    let r = s.get(&format!("/api/files/{}/content?download=1", id(&info))).send().await.unwrap();
    assert_eq!(r.headers()["content-type"], "application/pdf");
    assert!(r.headers()["content-disposition"].to_str().unwrap().contains("attachment"));
    assert_eq!(r.bytes().await.unwrap().to_vec(), bytes);
    let staging = d.path().join("users").join("123456789012345678").join("staging");
    assert_eq!(std::fs::read_dir(&staging).unwrap().count(), 0, "served copy removed");
    assert_eq!(s.json(s.get(&format!("/api/files/{}/check", id(&info)))).await.1["ok"], true);
    assert_eq!(s.req(reqwest::Method::DELETE, &format!("/api/files/{}", id(&info))).send().await.unwrap().status(), 204);
    assert_eq!(s.json(s.get("/api/files")).await.1, json!([]));
    assert!(stored_files(&d.path().join("users").join("123456789012345678").join("storage")).is_empty());
    // activity shows the upload and the delete
    let (_, a) = s.json(s.get("/api/activity?category=files")).await;
    let types: Vec<&str> = a["entries"].as_array().unwrap().iter().map(|e| e["type"].as_str().unwrap()).collect();
    assert_eq!(types, ["delete", "download", "upload"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn images_get_small_thumbnails_and_bad_ids_404() {
    let (_d, s) = app().await;
    let info = up(&s, "holiday.png", &png(800, 600), "").await;
    assert!(info["has_thumbnail"].as_bool().unwrap() && info["kind"] == "image");
    let r = s.get(&format!("/api/files/{}/thumbnail", id(&info))).send().await.unwrap();
    assert_eq!(r.headers()["content-type"], "image/webp");
    let t = image::load_from_memory(&r.bytes().await.unwrap()).unwrap();
    assert!(t.width().max(t.height()) <= 320);
    let broken = up(&s, "broken.jpg", b"\xff\xd8\xffnot really", "").await;
    assert!(broken["kind"] == "image" && broken["has_thumbnail"] == false);
    for bad in ["../../etc", &"x".repeat(32), &"0".repeat(31)] {
        assert_eq!(s.get(&format!("/api/files/{bad}")).send().await.unwrap().status(), 404, "{bad}");
    }
    s.req(reqwest::Method::DELETE, &format!("/api/files/{}", id(&info))).send().await.unwrap();
    assert!(!lib(&s).thumbs.has(&id(&info)));
    let empty = up(&s, "empty.txt", b"", "").await;
    assert_eq!((empty["size"].clone(), empty["chunks"].clone()), (json!(0), json!(0)));
    assert!(s.get(&format!("/api/files/{}/content", id(&empty))).send().await.unwrap().bytes().await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn corrupt_piece_blocks_download_and_check_names_it() {
    let (d, s) = app().await;
    let info = up(&s, "a.bin", &vec![b'a'; 2500], "").await;
    let m = lib(&s).store().load(&id(&info)).unwrap();
    let local = shard::storage::local::LocalStorage::new(&d.path().join("users").join("123456789012345678").join("storage"), 2000).unwrap();
    std::fs::write(local.path(&m.chunks[1].storage_ref).unwrap(), vec![b'b'; 1000]).unwrap();
    let (c, v) = s.json(s.get(&format!("/api/files/{}/content", id(&info)))).await;
    assert!(c == 500 && v["detail"].as_str().unwrap().contains("verification"), "{c} {v}");
    assert_eq!(s.json(s.get(&format!("/api/files/{}/check", id(&info)))).await.1["corrupt"], json!([1]));
}

#[tokio::test(flavor = "multi_thread")]
async fn streaming_ranges_fetch_only_what_they_cover() {
    let (_d, s) = app().await;
    let bytes = data(5500, 8);
    let info = up(&s, "clip.mp4", &bytes, "").await;
    let u = format!("/api/files/{}/stream", id(&info));
    let r = s.get(&u).header("Range", "bytes=1500-2499").send().await.unwrap();
    assert_eq!(r.status(), 206);
    assert_eq!(r.headers()["content-range"], "bytes 1500-2499/5500");
    assert_eq!(r.headers()["content-type"], "video/mp4");
    assert_eq!(r.bytes().await.unwrap().to_vec(), bytes[1500..2500].to_vec());
    let r = s.get(&u).header("Range", "bytes=-10").send().await.unwrap();
    assert_eq!(r.bytes().await.unwrap().to_vec(), bytes[5490..].to_vec());
    let r = s.get(&u).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["accept-ranges"], "bytes");
    assert_eq!(r.bytes().await.unwrap().to_vec(), bytes);
    let r = s.get(&u).header("Range", "bytes=9999-").send().await.unwrap();
    assert_eq!(r.status(), 416);
    assert_eq!(r.headers()["content-range"], "bytes */5500");
    let r = s.req(reqwest::Method::HEAD, &u).send().await.unwrap();
    assert_eq!(r.headers()["content-length"], "5500");
    // HTML is never served as a page of the app
    let html = up(&s, "x.html", b"<script>alert(1)</script>", "").await;
    let r = s.get(&format!("/api/files/{}/stream", id(&html))).send().await.unwrap();
    assert_eq!(r.headers()["content-type"], "application/octet-stream");
}

#[tokio::test(flavor = "multi_thread")]
async fn folders_nest_list_and_search() {
    let (_d, s) = app().await;
    let photos = mkdir(&s, "Photos", "").await;
    let trip = mkdir(&s, "Trip", &id(&photos)).await;
    assert!(trip["path"] == "Photos/Trip" && trip["parent"] == photos["id"]);
    up(&s, "top.txt", b"x", "").await;
    up(&s, "a.png", &png(40, 30), &id(&photos)).await;
    let f = up(&s, "b.txt", b"x", &id(&trip)).await;
    assert!(f["folder_id"] == trip["id"] && f["path"] == "Photos/Trip");
    assert_eq!(names(&s, "?folder=root").await, ["top.txt"]);
    assert_eq!(names(&s, &format!("?folder={}", id(&photos))).await, ["a.png"]);
    assert_eq!(names(&s, &format!("?folder={}&recursive=1", id(&photos))).await, ["a.png", "b.txt"]);
    assert_eq!(names(&s, "").await, ["a.png", "b.txt", "top.txt"]);
    let (_, fl) = s.json(s.get("/api/folders")).await;
    assert_eq!(fl.as_array().unwrap().iter().map(|x| x["path"].clone()).collect::<Vec<_>>(), [json!("Photos"), json!("Photos/Trip")]);

    // bad requests
    let a = mkdir(&s, "A", "").await;
    let b = mkdir(&s, "B", &id(&a)).await;
    assert_eq!(s.json(s.req(reqwest::Method::PATCH, &format!("/api/folders/{}", id(&a))).json(&json!({"parent": id(&b)}))).await.0, 400);
    assert_eq!(s.json(s.req(reqwest::Method::PATCH, &format!("/api/folders/{}", id(&a))).json(&json!({"parent": id(&a)}))).await.0, 400);
    assert_eq!(s.json(s.post("/api/folders").json(&json!({"name": "x", "parent": "f".repeat(32)}))).await.0, 404);
    let r = s.http.post(s.url(&format!("/api/files?name=x.txt&folder={}", "e".repeat(32)))).header("X-SharD-Token", APP_TOKEN).body("1").send().await.unwrap();
    assert_eq!(r.status(), 404);
    assert_eq!(s.get(&format!("/api/files?folder={}", "e".repeat(32))).send().await.unwrap().status(), 404);
    s.post(&format!("/api/folders/{}/trash", id(&a))).send().await.unwrap();
    let r = s.http.post(s.url(&format!("/api/files?name=x.txt&folder={}", id(&b)))).header("X-SharD-Token", APP_TOKEN).body("1").send().await.unwrap();
    assert_eq!(r.status(), 400);
    assert_eq!(s.json(s.post("/api/folders").json(&json!({"name": "y", "parent": id(&a)}))).await.0, 400);

    // search by name, type, folder and date
    let work = mkdir(&s, "Work Stuff", "").await;
    up(&s, "Quarterly Report.pdf", b"%PDF-1.4 x", &id(&work)).await;
    up(&s, "notes.txt", b"hi", &id(&work)).await;
    up(&s, "song.mp3", b"ID3....", "").await;
    assert_eq!(names(&s, "?q=report").await, ["Quarterly Report.pdf"]);
    assert_eq!(names(&s, "?q=REPORT%20quarterly").await, ["Quarterly Report.pdf"]);
    assert_eq!(names(&s, "?q=work").await, ["Quarterly Report.pdf", "notes.txt"]);
    assert_eq!(names(&s, "?kind=image").await, ["a.png"]);
    assert_eq!(names(&s, "?kind=audio,image").await, ["a.png", "song.mp3"]);
    assert_eq!(names(&s, "?q=notes&folder=root").await, Vec::<String>::new());
    assert_eq!(names(&s, &format!("?q=notes&folder={}", id(&work))).await, ["notes.txt"]);
    let today = shard::util::iso_utc(shard::util::now())[..10].to_string();
    assert_eq!(names(&s, &format!("?since={today}&until={today}")).await.len(), 6);
    assert!(names(&s, "?until=2000-01-01").await.is_empty());
    assert!(names(&s, "?since=2999-01-01T00:00:00Z").await.is_empty());
    assert_eq!(s.get("/api/files?kind=bogus").send().await.unwrap().status(), 400);
    assert_eq!(s.get("/api/files?since=yesterday").send().await.unwrap().status(), 400);
}

#[tokio::test(flavor = "multi_thread")]
async fn rename_move_trash_restore_empty() {
    let (d, s) = app().await;
    let storage = d.path().join("users").join("123456789012345678").join("storage");
    let bytes = data(3500, 9);
    let f = up(&s, "old.bin", &bytes, "").await;
    let docs = mkdir(&s, "Docs", "").await;
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let (c, g) = s.json(s.req(reqwest::Method::PATCH, &format!("/api/files/{}", id(&f))).json(&json!({"name": "new/../na:me.bin", "folder_id": id(&docs)}))).await;
    assert_eq!(c, 200);
    assert!(g["name"] == "na_me.bin" && g["folder_id"] == docs["id"]);
    assert_eq!(g["created_at"], f["created_at"], "upload time kept");
    assert_eq!(s.get(&format!("/api/files/{}/content", id(&f))).send().await.unwrap().bytes().await.unwrap().to_vec(), bytes);
    s.req(reqwest::Method::PATCH, &format!("/api/folders/{}", id(&docs))).json(&json!({"name": "Papers"})).send().await.unwrap();
    assert_eq!(s.json(s.get(&format!("/api/files/{}", id(&f)))).await.1["path"], "Papers");
    assert_eq!(s.json(s.req(reqwest::Method::PATCH, &format!("/api/files/{}", id(&f))).json(&json!({"folder_id": ""}))).await.1["folder_id"], "");

    let keep = up(&s, "keep.txt", b"k", "").await;
    let gone = up(&s, "gone.txt", &vec![b'g'; 1500], "").await;
    let pieces = stored_files(&storage).len();
    assert_eq!(s.post(&format!("/api/files/{}/trash", id(&gone))).send().await.unwrap().status(), 200);
    assert_eq!(names(&s, "?trash=1").await, ["gone.txt"]);
    assert_eq!(stored_files(&storage).len(), pieces, "pieces stay until emptied");
    s.post(&format!("/api/files/{}/restore", id(&gone))).send().await.unwrap();
    assert!(names(&s, "?trash=1").await.is_empty());
    s.post(&format!("/api/files/{}/trash", id(&gone))).send().await.unwrap();
    assert_eq!(s.json(s.post("/api/trash/empty")).await.1, json!({"files_deleted": 1, "folders_deleted": 0, "failed": 0}));
    assert_eq!(s.get(&format!("/api/files/{}", id(&gone))).send().await.unwrap().status(), 404);
    assert!(stored_files(&storage).len() < pieces);
    assert_eq!(s.get(&format!("/api/files/{}/content", id(&keep))).send().await.unwrap().status(), 200);

    // a trashed folder hides its files; they come back with it
    let a = mkdir(&s, "A", "").await;
    let b = mkdir(&s, "B", &id(&a)).await;
    up(&s, "in-a.txt", b"1", &id(&a)).await;
    let lone = up(&s, "in-b.txt", b"2", &id(&b)).await;
    s.post(&format!("/api/folders/{}/trash", id(&a))).send().await.unwrap();
    assert_eq!(names(&s, "").await, ["keep.txt", "na_me.bin"]);
    assert!(names(&s, "?trash=1").await.is_empty());
    let (_, fl) = s.json(s.get("/api/folders")).await;
    let by: std::collections::HashMap<String, Value> = fl.as_array().unwrap().iter().map(|x| (x["name"].as_str().unwrap().to_string(), x.clone())).collect();
    assert!(by["A"]["trashed_at"].is_string() && by["B"]["in_trash"] == true && by["B"]["trashed_at"].is_null());
    s.post(&format!("/api/folders/{}/restore", id(&a))).send().await.unwrap();
    assert_eq!(names(&s, "").await, ["in-a.txt", "in-b.txt", "keep.txt", "na_me.bin"]);
    s.post(&format!("/api/files/{}/trash", id(&lone))).send().await.unwrap();
    s.post(&format!("/api/folders/{}/trash", id(&b))).send().await.unwrap();
    s.post("/api/trash/empty").send().await.unwrap();
    assert_eq!(s.get(&format!("/api/files/{}", id(&lone))).send().await.unwrap().status(), 404);
    let (c, r) = s.json(s.req(reqwest::Method::DELETE, &format!("/api/folders/{}", id(&a)))).await;
    assert_eq!((c, r), (200, json!({"files_deleted": 1, "folders_deleted": 1})));
    assert_eq!(names(&s, "").await, ["keep.txt", "na_me.bin"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn stars_recents_usage_bulk() {
    let (_d, s) = app().await;
    let a = up(&s, "a.txt", &vec![b'x'; 1000], "").await;
    let b = up(&s, "b.bin", &vec![b'y'; 500], "").await;
    let (c, v) = s.json(s.post(&format!("/api/files/{}/star", id(&a))).json(&json!({"starred": true}))).await;
    assert!(c == 200 && v["starred"] == true);
    assert_eq!(names(&s, "?starred=1").await, ["a.txt"]);
    s.post(&format!("/api/files/{}/star", id(&a))).json(&json!({"starred": false})).send().await.unwrap();
    assert!(names(&s, "?starred=1").await.is_empty());

    let (_, rec) = s.json(s.get("/api/recent")).await;
    assert!(rec.as_array().unwrap().iter().all(|r| r["recent_reason"] == "uploaded"));
    assert_eq!(s.post(&format!("/api/files/{}/opened", id(&a))).send().await.unwrap().status(), 204);
    let (_, rec) = s.json(s.get("/api/recent")).await;
    assert!(rec[0]["id"] == a["id"] && rec[0]["recent_reason"] == "opened");

    up(&s, "a.txt", &vec![b'z'; 300], "").await; // new version: the 1000-byte copy becomes a version
    s.post(&format!("/api/files/{}/trash", id(&b))).send().await.unwrap();
    let (_, u) = s.json(s.get("/api/storage/usage")).await;
    assert_eq!((u["files"].clone(), u["versions"].clone(), u["trash"].clone(), u["total"].clone()), (json!(300), json!(1000), json!(500), json!(1800)));
    assert_eq!(u["by_kind"], json!({"document": 300}));
    assert_eq!(u["places"], json!([{"provider": "local", "channel_id": "", "bytes": 1800, "files": 3}]));
    assert!(u["disk"]["free"].as_u64().unwrap() > 0 && u["file_count"] == 2);

    let dest = mkdir(&s, "Dest", "").await;
    let sub = mkdir(&s, "Sub", "").await;
    let c1 = up(&s, "c.txt", b"c", "").await;
    let d1 = up(&s, "d.txt", b"d", "").await;
    let (_, r) = s.json(s.post("/api/bulk").json(&json!({"action": "move", "files": [id(&c1), id(&d1)], "folders": [id(&sub)], "folder_id": id(&dest)}))).await;
    assert_eq!(r, json!({"done": 3, "failed": []}));
    assert_eq!(names(&s, &format!("?folder={}", id(&dest))).await, ["c.txt", "d.txt"]);
    let (_, r) = s.json(s.post("/api/bulk").json(&json!({"action": "star", "files": [id(&c1), "f".repeat(32)]}))).await;
    assert_eq!(r, json!({"done": 1, "failed": [{"id": "f".repeat(32), "error": "Not found"}]}));
    assert_eq!(s.json(s.post("/api/bulk").json(&json!({"action": "star", "folders": [id(&sub)]}))).await.0, 400);
    s.post("/api/bulk").json(&json!({"action": "trash", "files": [id(&c1), id(&d1)]})).send().await.unwrap();
    assert_eq!(names(&s, "?trash=1").await, ["b.bin", "c.txt", "d.txt"]);
    let (_, r) = s.json(s.post("/api/bulk").json(&json!({"action": "delete", "files": [id(&d1)], "folders": [id(&dest)]}))).await;
    assert_eq!(r["failed"], json!([]));
    assert_eq!(s.json(s.post("/api/bulk").json(&json!({"action": "nuke", "files": []}))).await.0, 422);
    assert_eq!(s.json(s.post("/api/bulk").json(&json!({"action": "trash", "files": ["../x"]}))).await.0, 400);
}

#[tokio::test(flavor = "multi_thread")]
async fn versions_keep_history_and_restore_swaps() {
    let (_d, s) = app().await;
    let folder = mkdir(&s, "Docs", "").await;
    let v1 = up(&s, "Report.txt", &b"one".repeat(400), &id(&folder)).await;
    s.post(&format!("/api/files/{}/star", id(&v1))).json(&json!({"starred": true})).send().await.unwrap();
    let other = up(&s, "report.txt", b"elsewhere", "").await;
    let v2 = up(&s, "report.txt", &b"two".repeat(400), &id(&folder)).await;
    let cur = s.json(s.get(&format!("/api/files/{}", id(&v2)))).await.1;
    assert!(cur["versions"] == 1 && cur["starred"] == true, "{cur}");
    let (_, list) = s.json(s.get("/api/files")).await;
    let mut ids: Vec<String> = list.as_array().unwrap().iter().map(id).collect();
    ids.sort();
    let mut want = vec![id(&v2), id(&other)];
    want.sort();
    assert_eq!(ids, want);
    let (_, vs) = s.json(s.get(&format!("/api/files/{}/versions", id(&v2)))).await;
    assert!(vs[0]["id"] == v1["id"] && vs[0]["version_of"] == v2["id"]);
    assert_eq!(s.get(&format!("/api/files/{}/content", id(&v1))).send().await.unwrap().bytes().await.unwrap().to_vec(), b"one".repeat(400));
    assert_eq!(s.json(s.req(reqwest::Method::PATCH, &format!("/api/files/{}", id(&v1))).json(&json!({"name": "z"}))).await.0, 400);
    assert_eq!(s.json(s.post(&format!("/api/files/{}/trash", id(&v1)))).await.0, 400);
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let v3 = up(&s, "report.txt", b"three", &id(&folder)).await;
    let (_, vs) = s.json(s.get(&format!("/api/files/{}/versions", id(&v3)))).await;
    assert_eq!(vs.as_array().unwrap().iter().map(id).collect::<Vec<_>>(), [id(&v2), id(&v1)]);
    let (c, r) = s.json(s.post(&format!("/api/versions/{}/restore", id(&v1)))).await;
    assert!(c == 200 && r["version_of"] == "" && r["name"] == "report.txt" && r["folder_id"] == folder["id"] && r["starred"] == true, "{r}");
    let (_, vs) = s.json(s.get(&format!("/api/files/{}/versions", id(&v1)))).await;
    let got: std::collections::HashSet<String> = vs.as_array().unwrap().iter().map(id).collect();
    assert_eq!(got, [id(&v2), id(&v3)].into_iter().collect());
    s.post(&format!("/api/files/{}/trash", id(&v1))).send().await.unwrap();
    assert_eq!(names(&s, "?trash=1").await, ["report.txt"]);
    s.post("/api/trash/empty").send().await.unwrap();
    assert_eq!(lib(&s).store().ids(), vec![id(&other)]);

    // more than MAX_VERSIONS copies: the oldest go
    for i in 0..13 {
        up(&s, "n.txt", format!("{i}").repeat(10).as_bytes(), "").await;
    }
    let (_, list) = s.json(s.get("/api/files?q=n.txt")).await;
    let last = id(&list[0]);
    assert_eq!(s.json(s.get(&format!("/api/files/{last}/versions"))).await.1.as_array().unwrap().len(), shard::library::MAX_VERSIONS);
    // a trashed file of the same name is not superseded
    let t = up(&s, "x.txt", b"1", "").await;
    s.post(&format!("/api/files/{}/trash", id(&t))).send().await.unwrap();
    let t2 = up(&s, "x.txt", b"2", "").await;
    assert_eq!(s.json(s.get(&format!("/api/files/{}", id(&t2)))).await.1["versions"], 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn zip_jobs_and_background_uploads() {
    let (d, s) = app().await;
    let l = lib(&s);
    l.transfers.start();
    let top = mkdir(&s, "Trip", "").await;
    let inner = mkdir(&s, "Day 1", &id(&top)).await;
    up(&s, "a.txt", &vec![b'A'; 1500], &id(&top)).await;
    up(&s, "b.txt", &vec![b'B'; 10], &id(&inner)).await;
    let gone = up(&s, "gone.txt", b"G", &id(&inner)).await;
    s.post(&format!("/api/files/{}/trash", id(&gone))).send().await.unwrap();
    let loose = up(&s, "a.txt", &vec![b'L'; 5], "").await;
    let items = l.zip_items(&[id(&loose)], &[id(&top)]).unwrap();
    let mut arcs: Vec<String> = items.iter().map(|x| x.1.clone()).collect();
    arcs.sort();
    assert_eq!(arcs, ["Trip/Day 1/b.txt", "Trip/a.txt", "a.txt"]);
    let dest = d.path().join("out").join("trip.zip");
    let job = l.transfers.zip(&items, &dest, "trip.zip").unwrap();
    assert!(job["kind"] == "zip" && job["size"] == 1515);
    assert!(l.transfers.wait_idle(std::time::Duration::from_secs(10)).await);
    assert_eq!(l.transfers.get(&id(&job)).unwrap()["state"], "done");
    let mut z = zip::ZipArchive::new(std::fs::File::open(&dest).unwrap()).unwrap();
    use std::io::Read;
    let mut read = |n: &str| {
        let mut b = vec![];
        z.by_name(n).unwrap().read_to_end(&mut b).unwrap();
        b
    };
    assert_eq!(read("Trip/a.txt"), vec![b'A'; 1500]);
    assert_eq!(read("Trip/Day 1/b.txt"), vec![b'B'; 10]);
    assert_eq!(read("a.txt"), vec![b'L'; 5]);

    // the desktop window's zip route: name first, then the job
    let (_, r) = s.json(s.post("/api/desktop/zip").json(&json!({"file_ids": [], "folder_ids": [id(&top)], "name": "Trip"}))).await;
    assert_eq!(r, json!({"ok": true, "filename": "Trip.zip"}));

    // background upload into a folder
    let a = mkdir(&s, "Bg", "").await;
    let r = s.http.post(s.url(&format!("/api/files?name=bg.bin&background=1&folder={}", id(&a)))).header("X-SharD-Token", APP_TOKEN).body(vec![b'z'; 2500]).send().await.unwrap();
    assert_eq!(r.status(), 202);
    let job: Value = r.json().await.unwrap();
    assert!(l.transfers.wait_idle(std::time::Duration::from_secs(10)).await);
    assert_eq!(names(&s, &format!("?folder={}", id(&a))).await, ["bg.bin"]);
    let (_, jobs) = s.json(s.get("/api/transfers")).await;
    assert!(jobs.as_array().unwrap().iter().any(|j| j["id"] == job["id"] && j["state"] == "done"));
}

#[tokio::test(flavor = "multi_thread")]
async fn upload_limit_and_validation() {
    let (_d, s) = app().await;
    assert_eq!(s.json(s.post("/api/folders").json(&json!({"name": ""}))).await.0, 422);
    assert_eq!(s.json(s.post("/api/folders").body("{bad")).await.0, 422);
    let r = s.http.post(s.url("/api/files")).header("X-SharD-Token", APP_TOKEN).body("x").send().await.unwrap();
    assert_eq!(r.status(), 422, "a name is required");
    assert_eq!(s.json(s.get("/api/auth/me")).await.1["signed_in"], true);
}
