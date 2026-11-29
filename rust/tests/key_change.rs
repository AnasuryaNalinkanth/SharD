//! Change encryption key: re-wrap file keys, full re-encrypt, crash and
//! resume, the Discord backup moving to the new key (port of test_key_change.py).

mod common;

use std::time::Duration;

use common::*;
use serde_json::{json, Value};
use shard::crypto::{FileCipher, Keyring, MasterKey};

async fn app() -> (tempfile::TempDir, Server) {
    std::env::set_var("CHUNK_SIZE_BYTES", "1000");
    std::env::set_var("LOCAL_OBJECT_LIMIT_BYTES", "2000");
    let d = tempfile::tempdir().unwrap();
    let st = signed_in(d.path(), shard::storage::discord::Net::new("http://127.0.0.1:9")).await;
    (d, serve(st, None).await)
}

async fn change(s: &Server, full: bool) -> Value {
    let (_, new) = s.json(s.post("/api/security/key/new")).await;
    let rk = new["recovery_key"].as_str().unwrap();
    let (c, v) = s.json(s.post("/api/security/key/change").json(&json!({"confirm": &rk[rk.len() - 4..], "full": full}))).await;
    assert_eq!(c, 202, "{v}");
    assert!(s.state.library().unwrap().key_change.wait(Duration::from_secs(30)).await);
    let (_, st) = s.json(s.get("/api/security/key")).await;
    assert_eq!(st["state"], "idle", "{st}");
    new
}

fn keys_dir(d: &tempfile::TempDir) -> std::path::PathBuf {
    d.path().join("users").join("123456789012345678").join("keys")
}

#[tokio::test(flavor = "multi_thread")]
async fn change_key_rewraps_without_reuploading() {
    let (d, s) = app().await;
    let lib = s.state.library().unwrap();
    let mut ids = vec![];
    let mut datas = vec![];
    for (i, n) in ["a.bin", "b.bin", "c.bin"].iter().enumerate() {
        let b = vec![i as u8; 900 + 700 * i];
        ids.push(upload(&s, n, &b, "").await["id"].as_str().unwrap().to_string());
        datas.push(b);
    }
    let old = lib.keyring().primary();
    let before: Vec<Vec<String>> = ids.iter().map(|f| lib.store().load(f).unwrap().chunks.iter().map(|c| c.storage_ref.clone()).collect()).collect();
    let created: Vec<String> = ids.iter().map(|f| lib.get(f).unwrap().created_at).collect();
    let new = change(&s, false).await;
    let nid = new["key_id"].as_str().unwrap();
    assert!(lib.keyring().primary().key_id == nid && nid != old.key_id);
    assert_eq!(lib.keyring().all().iter().map(|k| k.key_id.clone()).collect::<Vec<_>>(), [nid]);
    assert!(!keys_dir(&d).join(format!("{}.key", old.key_id)).exists());
    assert_eq!(Keyring::open(&keys_dir(&d)).unwrap().primary().key_id, nid, "survives a restart");
    for (i, f) in ids.iter().enumerate() {
        let m = lib.store().load(f).unwrap();
        assert_eq!(m.key_ref.as_deref(), Some(&*format!("master:{nid}")));
        assert_eq!(m.chunks.iter().map(|c| c.storage_ref.clone()).collect::<Vec<_>>(), before[i], "no piece uploaded again");
        assert_eq!(lib.get(f).unwrap().created_at, created[i]);
        let got = s.get(&format!("/api/files/{f}/content")).send().await.unwrap().bytes().await.unwrap();
        assert_eq!(got.to_vec(), datas[i]);
    }
    let m = lib.store().load(&ids[0]).unwrap();
    assert!(FileCipher::open(&old, &m.file_uid, m.wrapped_key.as_deref().unwrap()).is_err(), "the old key opens nothing");
    let (_, act) = s.json(s.get("/api/activity?category=security")).await;
    assert_eq!(act["entries"][0]["text"], "Changed your encryption key. The old recovery key no longer works.");
    assert_eq!(lib.activity.sealed_with(), [nid.to_string()].into_iter().collect());
    assert!(!keys_dir(&d).join("change").join("journal.json").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_confirmation_changes_nothing() {
    let (_d, s) = app().await;
    let lib = s.state.library().unwrap();
    let old = lib.keyring().primary().key_id.clone();
    assert_eq!(s.json(s.post("/api/security/key/change").json(&json!({"confirm": "abcd"}))).await.0, 400, "no key yet");
    let (_, new) = s.json(s.post("/api/security/key/new")).await;
    let wrong = if new["recovery_key"].as_str().unwrap().ends_with("0000") { "1111" } else { "0000" };
    let (c, v) = s.json(s.post("/api/security/key/change").json(&json!({"confirm": wrong}))).await;
    assert!(c == 400 && v["detail"].as_str().unwrap().contains("last 4 characters"));
    assert_eq!(lib.keyring().primary().key_id, old);
    assert_eq!(s.json(s.get("/api/security/key")).await.1["state"], "pending");
    assert_eq!(s.req(reqwest::Method::DELETE, "/api/security/key/new").send().await.unwrap().status(), 204);
    assert_eq!(s.json(s.get("/api/security/key")).await.1["state"], "idle");
}

#[tokio::test(flavor = "multi_thread")]
async fn full_reencrypt_replaces_every_piece() {
    let (_d, s) = app().await;
    let lib = s.state.library().unwrap();
    let bytes = vec![b'Q'; 3500];
    let fid = upload(&s, "q.bin", &bytes, "").await["id"].as_str().unwrap().to_string();
    let m0 = lib.store().load(&fid).unwrap();
    change(&s, true).await;
    let m1 = lib.store().load(&fid).unwrap();
    assert_ne!(m1.wrapped_key, m0.wrapped_key);
    let old: std::collections::HashSet<_> = m0.chunks.iter().map(|c| c.storage_ref.clone()).collect();
    assert!(m1.chunks.iter().all(|c| !old.contains(&c.storage_ref)));
    for r in &old {
        assert!(lib.engine.adapter().get(r).await.is_err(), "old pieces deleted");
    }
    assert_eq!(s.get(&format!("/api/files/{fid}/content")).send().await.unwrap().bytes().await.unwrap().to_vec(), bytes);
    assert!(lib.engine.check_file(&fid).await.unwrap().ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn crash_mid_swap_resumes_and_finishes() {
    let (d, s) = app().await;
    let lib = s.state.library().unwrap();
    let mut ids = vec![];
    for i in 0..4u8 {
        ids.push(upload(&s, &format!("{i}.bin"), &vec![i; 1200], "").await["id"].as_str().unwrap().to_string());
    }
    let (_, new) = s.json(s.post("/api/security/key/new")).await;
    *lib.key_change.crash_after_swaps.lock().unwrap() = Some(2);
    let rk = new["recovery_key"].as_str().unwrap();
    s.post("/api/security/key/change").json(&json!({"confirm": &rk[rk.len() - 4..]})).send().await.unwrap();
    lib.key_change.wait(Duration::from_secs(10)).await;
    let j: Value = serde_json::from_str(&std::fs::read_to_string(keys_dir(&d).join("change").join("journal.json")).unwrap()).unwrap();
    assert_eq!(j["phase"], "swap");
    // half the files have the new wrapped key, half the old: all still open
    for (i, f) in ids.iter().enumerate() {
        assert_eq!(s.get(&format!("/api/files/{f}/content")).send().await.unwrap().bytes().await.unwrap().to_vec(), vec![i as u8; 1200]);
    }
    // "restart": a new library over the same folders resumes the change
    s.state.close_library().await;
    let st2 = signed_in(d.path(), shard::storage::discord::Net::new("http://127.0.0.1:9")).await;
    let lib2 = st2.library().unwrap();
    assert!(lib2.key_change.resume_if_needed().await);
    assert!(lib2.key_change.wait(Duration::from_secs(30)).await);
    let nid = new["key_id"].as_str().unwrap();
    assert_eq!(lib2.keyring().primary().key_id, nid);
    assert_eq!(lib2.keyring().all().len(), 1);
    for (i, f) in ids.iter().enumerate() {
        assert_eq!(lib2.store().load(f).unwrap().key_ref.as_deref(), Some(&*format!("master:{nid}")));
        let out = d.path().join(format!("o{i}"));
        lib2.restore_to(f, &out, true).await.unwrap();
        assert_eq!(std::fs::read(out).unwrap(), vec![i as u8; 1200]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn queued_upload_moves_to_the_new_key() {
    let (_d, s) = app().await;
    let lib = s.state.library().unwrap();
    let (jid, tmp) = lib.transfers.new_upload_path();
    std::fs::write(&tmp, vec![b'w'; 2200]).unwrap();
    let job = lib.transfers.upload(&jid, &tmp, "later.bin", 2200, "", "").unwrap(); // queued: the worker isn't running
    let old = lib.keyring().primary().key_id.clone();
    let new = change(&s, false).await;
    lib.transfers.start();
    assert!(lib.transfers.wait_idle(Duration::from_secs(10)).await);
    let fid = job["file_id"].as_str().unwrap();
    let m = lib.store().load(fid).unwrap();
    assert_eq!(m.key_ref.as_deref(), Some(&*format!("master:{}", new["key_id"].as_str().unwrap())));
    assert!(lib.keyring().all().iter().all(|k| k.key_id != old));
    assert_eq!(s.get(&format!("/api/files/{fid}/content")).send().await.unwrap().bytes().await.unwrap().to_vec(), vec![b'w'; 2200]);
}

#[tokio::test(flavor = "multi_thread")]
async fn discord_backup_moves_to_the_new_key_and_old_recovery_key_is_useless() {
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    let pc1 = pc(&f, &d.path().join("pc1")).await;
    connect(&pc1).await;
    let a = upload(&pc1, "a.txt", &b"alpha ".repeat(300), "").await;
    pc1.post("/api/folders").json(&json!({"name": "Docs"})).send().await.unwrap();
    let old_rk = pc1.state.library().unwrap().keyring().primary().recovery_key();
    let new = change(&pc1, false).await;
    let ch = index_channel(&f);
    let blobs: Vec<Vec<u8>> = {
        let s = f.s();
        s.channels[&ch].iter().map(|m| {
            let url = m["attachments"][0]["url"].as_str().unwrap();
            s.blobs[url.split("/cdn").nth(1).unwrap()].clone()
        }).collect()
    };
    for b in blobs {
        assert_eq!(String::from_utf8_lossy(&b[5..21]), new["key_id"].as_str().unwrap(), "every entry sealed with the new key");
    }
    let pc2 = pc(&f, &d.path().join("pc2")).await;
    connect(&pc2).await;
    let (_, r) = pc2.json(pc2.post("/api/settings/restore").json(&json!({"recovery_key": old_rk}))).await;
    assert_eq!(r["restored"], 0);
    let pc3 = pc(&f, &d.path().join("pc3")).await;
    connect(&pc3).await;
    let (_, r) = pc3.json(pc3.post("/api/settings/restore").json(&json!({"recovery_key": new["recovery_key"]}))).await;
    assert!(r["restored"] == 1 && r["folders"] == 1, "{r}");
    let got = pc3.get(&format!("/api/files/{}/content", a["id"].as_str().unwrap())).send().await.unwrap().bytes().await.unwrap();
    assert_eq!(got.to_vec(), b"alpha ".repeat(300));
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_backup_upload_keeps_the_old_key_until_try_again() {
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    let p = pc(&f, &d.path().join("pc")).await;
    connect(&p).await;
    let lib = p.state.library().unwrap();
    let file = upload(&p, "a.txt", &vec![b'x'; 1500], "").await;
    let old = lib.keyring().primary().key_id.clone();
    let (_, new) = p.json(p.post("/api/security/key/new")).await;
    f.s().fail_next = vec![500; 40]; // Discord down
    let rk = new["recovery_key"].as_str().unwrap();
    p.post("/api/security/key/change").json(&json!({"confirm": &rk[rk.len() - 4..]})).send().await.unwrap();
    assert!(lib.key_change.wait(Duration::from_secs(30)).await);
    f.s().fail_next.clear();
    let (_, st) = p.json(p.get("/api/security/key")).await;
    assert!(st["state"] == "failed" && st["phase"] == "backup" && st["error"].as_str().unwrap().contains("Try again"), "{st}");
    assert!(lib.keyring().all().iter().any(|k| k.key_id == old), "old key still here");
    assert_eq!(p.get(&format!("/api/files/{}/content", file["id"].as_str().unwrap())).send().await.unwrap().bytes().await.unwrap().len(), 1500);
    assert_eq!(p.json(p.post("/api/security/key/new")).await.0, 400, "finish this one first");
    assert_eq!(p.json(p.post("/api/security/key/resume")).await.0, 202);
    assert!(lib.key_change.wait(Duration::from_secs(30)).await);
    assert_eq!(p.json(p.get("/api/security/key")).await.1["state"], "idle");
    assert_eq!(lib.keyring().all().iter().map(|k| k.key_id.clone()).collect::<Vec<_>>(), [new["key_id"].as_str().unwrap().to_string()]);
    let _ = MasterKey::generate();
}
