//! Folder sync: a folder on this PC backed up into SharD, one way (port of
//! test_folder_sync.py), including the live file watcher.

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use serde_json::json;
use shard::library::sync::{FolderSync, DEBOUNCE, MAX_DELAY};
use shard::library::{Library, Search};

fn put(path: &Path, bytes: &[u8], age: f64) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
    shard::util::set_mtime(path, shard::util::now() - age).unwrap();
}

fn by_path(lib: &Library) -> std::collections::HashMap<(String, String), shard::library::FileInfo> {
    lib.list().into_iter().map(|f| ((f.path.clone(), f.name.clone()), f)).collect()
}

async fn scan(lib: &Library, sid: &str) -> (usize, usize) {
    let r = lib.sync.scan(sid).await.unwrap();
    assert!(lib.transfers.wait_idle(Duration::from_secs(10)).await);
    r
}

fn setup() -> (tempfile::TempDir, tempfile::TempDir, Arc<Library>) {
    let d = tempfile::tempdir().unwrap();
    let pc = tempfile::tempdir().unwrap(); // folders "on the PC", outside the library's data folder
    let lib = local_library(d.path());
    lib.transfers.start();
    (d, pc, lib)
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_uploads_updates_and_trashes() {
    let (d, pc, lib) = setup();
    let src = pc.path().join("Camera");
    put(&src.join("a.txt"), &vec![b'A'; 1500], 60.0);
    put(&src.join("trip").join("b.txt"), &vec![b'B'; 10], 60.0);
    put(&src.join("trip").join("deep").join("c.txt"), b"C", 60.0);
    put(&src.join("desktop.ini"), b"skip me", 60.0);
    put(&src.join("~$draft.docx"), b"office lock file", 60.0);
    let s = lib.sync.add(&src.to_string_lossy()).await.unwrap();
    assert!(s["name"] == "Camera" && s["paused"] == false);
    let sid = s["id"].as_str().unwrap().to_string();
    assert_eq!(scan(&lib, &sid).await, (3, 0));
    let files = by_path(&lib);
    let keys: std::collections::HashSet<(String, String)> = files.keys().cloned().collect();
    let want: std::collections::HashSet<(String, String)> =
        [("Camera", "a.txt"), ("Camera/trip", "b.txt"), ("Camera/trip/deep", "c.txt")].iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
    assert_eq!(keys, want);
    let out = d.path().join("a.out");
    lib.restore_to(&files[&("Camera".into(), "a.txt".into())].id, &out, false).await.unwrap();
    assert_eq!(std::fs::read(out).unwrap(), vec![b'A'; 1500]);
    assert_eq!(scan(&lib, &sid).await, (0, 0), "nothing changed: nothing uploaded");
    // a change becomes a new version; a deletion goes to the trash
    put(&src.join("a.txt"), b"A2", 30.0);
    std::fs::remove_file(src.join("trip").join("b.txt")).unwrap();
    assert_eq!(scan(&lib, &sid).await, (1, 1));
    let files = by_path(&lib);
    let a = &files[&("Camera".into(), "a.txt".into())];
    assert!(a.size == 2 && a.versions == 1, "{a:?}");
    assert!(!files.contains_key(&("Camera/trip".into(), "b.txt".into())));
    let trash: Vec<String> = lib.search(&Search { trash: true, ..Default::default() }).unwrap().into_iter().map(|f| f.name).collect();
    assert_eq!(trash, ["b.txt"]);
    let st = lib.sync.get(&sid).unwrap();
    assert!(st["files"] == 2 && st["error"].is_null());
    assert!(["updated", "trashed"].contains(&st["events"][0]["what"].as_str().unwrap()));
    // a file still being written waits for the next scan
    put(&src.join("new.txt"), b"x", 0.0);
    assert_eq!(scan(&lib, &sid).await.0, 0);
    put(&src.join("new.txt"), b"x", 60.0);
    assert_eq!(scan(&lib, &sid).await.0, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn catch_up_after_restart_pause_and_bad_folders() {
    let (_d, pc, lib) = setup();
    let src = pc.path().join("Music");
    put(&src.join("one.mp3"), &vec![b'1'; 100], 60.0);
    let s = lib.sync.add(&src.to_string_lossy()).await.unwrap();
    let sid = s["id"].as_str().unwrap().to_string();
    scan(&lib, &sid).await;
    put(&src.join("two.mp3"), &vec![b'2'; 100], 60.0);
    std::fs::remove_file(src.join("one.mp3")).unwrap();
    let again = FolderSync::new(Arc::downgrade(&lib), &lib.root); // a new launch reads sync.json
    assert_eq!(again.scan(&sid).await.unwrap(), (1, 1));
    assert!(lib.transfers.wait_idle(Duration::from_secs(10)).await);
    assert_eq!(lib.list().into_iter().map(|f| f.name).collect::<Vec<_>>(), ["two.mp3"]);

    let p = pc.path().join("P");
    put(&p.join("x.txt"), b"x", 60.0);
    let s2 = lib.sync.add(&p.to_string_lossy()).await.unwrap();
    let sid2 = s2["id"].as_str().unwrap().to_string();
    lib.sync.set_paused(&sid2, true).unwrap();
    lib.sync.set_paused(&sid, true).unwrap();
    assert_eq!(lib.sync.scan_all().await, (0, 0));
    lib.sync.set_paused(&sid2, false).unwrap();
    assert_eq!(lib.sync.scan_all().await.0, 1);
    assert!(lib.transfers.wait_idle(Duration::from_secs(10)).await);
    assert!(lib.sync.add(&pc.path().join("nope").to_string_lossy()).await.unwrap_err().to_string().contains("exists"));
    std::fs::create_dir_all(p.join("sub")).unwrap();
    assert!(lib.sync.add(&p.join("sub").to_string_lossy()).await.unwrap_err().to_string().contains("overlaps"));
    assert!(lib.sync.add(&lib.root.to_string_lossy()).await.unwrap_err().to_string().contains("own data"));
    lib.sync.remove(&sid2).unwrap();
    assert_eq!(lib.sync.list().len(), 1);
    assert!(lib.list().iter().any(|f| f.name == "x.txt"), "kept in SharD");

    // pause all is remembered across restarts
    lib.sync.set_paused_all(true);
    assert!(lib.sync.paused_all() && lib.sync.scan_all().await == (0, 0));
    assert!(FolderSync::new(Arc::downgrade(&lib), &lib.root).paused_all());
    lib.sync.set_paused_all(false);
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_folder_and_trashed_target_are_reported() {
    let (_d, pc, lib) = setup();
    let src = pc.path().join("Gone");
    put(&src.join("x.txt"), b"x", 60.0);
    let s = lib.sync.add(&src.to_string_lossy()).await.unwrap();
    let sid = s["id"].as_str().unwrap().to_string();
    scan(&lib, &sid).await;
    lib.trash_folder(s["folder_id"].as_str().unwrap()).await.unwrap();
    put(&src.join("y.txt"), b"y", 60.0);
    lib.sync.scan(&sid).await.unwrap();
    assert!(lib.sync.get(&sid).unwrap()["error"].as_str().unwrap().contains("trash"));
    std::fs::remove_dir_all(&src).unwrap();
    lib.sync.scan(&sid).await.unwrap();
    assert!(lib.sync.get(&sid).unwrap()["error"].as_str().unwrap().contains("can't be found"));
}

#[test]
fn debounce_waits_for_quiet_but_not_forever() {
    let d = tempfile::tempdir().unwrap();
    let s = FolderSync::new(std::sync::Weak::new(), d.path());
    let t0 = Instant::now();
    s.changed("a");
    let (ready, next) = s.due(t0);
    assert!(ready.is_empty() && next.is_some());
    let (ready, _) = s.due(t0 + Duration::from_secs_f64(DEBOUNCE + 0.1));
    assert_eq!(ready, ["a"]);
    assert_eq!(s.due(t0 + Duration::from_secs(1000)), (vec![], None), "taken once");
    // a folder that never goes quiet is still scanned MAX_DELAY after its first change
    s.changed("busy");
    let first = Instant::now();
    assert_eq!(s.due(first + Duration::from_secs_f64(MAX_DELAY + 0.1)).0, ["busy"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn watcher_syncs_changes_without_waiting_for_the_periodic_scan() {
    let (_d, pc, lib) = setup();
    let src = pc.path().join("Live");
    std::fs::create_dir_all(&src).unwrap();
    let s = lib.sync.add(&src.to_string_lossy()).await.unwrap();
    let sid = s["id"].as_str().unwrap().to_string();
    *lib.sync.interval.lock().unwrap() = 3600.0; // only the watcher can trigger the second scan
    *lib.sync.watched_interval.lock().unwrap() = 3600.0;
    lib.sync.start();
    let deadline = Instant::now() + Duration::from_secs(30);
    while lib.sync.get(&sid).unwrap()["last_scan_at"].is_null() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    put(&src.join("new.txt"), b"hello", 30.0);
    while lib.sync.get(&sid).unwrap()["files"] == 0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(lib.sync.get(&sid).unwrap()["files"], 1, "the watcher noticed the new file");
    assert!(lib.transfers.wait_idle(Duration::from_secs(10)).await);
    assert_eq!(lib.list().into_iter().map(|f| f.name).collect::<Vec<_>>(), ["new.txt"]);
    lib.sync.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_routes_and_activity() {
    std::env::set_var("CHUNK_SIZE_BYTES", "1000");
    std::env::set_var("LOCAL_OBJECT_LIMIT_BYTES", "2000");
    let d = tempfile::tempdir().unwrap();
    let pc = tempfile::tempdir().unwrap();
    let st = signed_in(d.path(), shard::storage::discord::Net::new("http://127.0.0.1:9")).await;
    let srv = serve(st.clone(), None).await;
    st.library().unwrap().transfers.start();
    let src = pc.path().join("Routes");
    put(&src.join("r.txt"), b"r", 60.0);
    let (c, v) = srv.json(srv.post("/api/sync").json(&json!({"path": src.to_string_lossy()}))).await;
    assert_eq!(c, 201, "{v}");
    let sid = v["id"].as_str().unwrap().to_string();
    assert_eq!(srv.json(srv.post("/api/sync").json(&json!({"path": "relative/path"}))).await.0, 400);
    let (_, run) = srv.json(srv.post(&format!("/api/sync/{sid}/run"))).await;
    assert!(run["uploaded"] == 1 && run["folder"]["files"] == 1, "{run}");
    let (_, p) = srv.json(srv.req(reqwest::Method::PATCH, &format!("/api/sync/{sid}")).json(&json!({"paused": true}))).await;
    assert_eq!(p["paused"], true);
    srv.req(reqwest::Method::PATCH, &format!("/api/sync/{sid}")).json(&json!({"paused": true})).send().await.unwrap(); // no change, no entry
    assert_eq!(srv.json(srv.get("/api/sync")).await.1[0]["id"], sid.as_str());
    assert_eq!(srv.req(reqwest::Method::DELETE, &format!("/api/sync/{sid}")).send().await.unwrap().status(), 204);
    assert_eq!(srv.req(reqwest::Method::DELETE, &format!("/api/sync/{sid}")).send().await.unwrap().status(), 404);
    assert_eq!(srv.json(srv.get("/api/sync/state")).await.1, json!({"paused": false}));
    assert_eq!(srv.json(srv.req(reqwest::Method::PUT, "/api/sync/state").json(&json!({"paused": true}))).await.1, json!({"paused": true}));
    let (_, a) = srv.json(srv.get("/api/activity?category=sync")).await;
    let types: Vec<&str> = a["entries"].as_array().unwrap().iter().map(|e| e["type"].as_str().unwrap()).collect();
    assert_eq!(types, ["sync_paused", "sync_stopped", "sync_paused", "sync_started"]);
}
