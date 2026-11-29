//! Durable transfers: resume after a closed app, whole-transfer retries,
//! cancel, downloads (port of test_transfers.py).

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use shard::engine::reconstruction::restore_resumable;
use shard::engine::NO_RETRY;
use shard::error::Error;
use shard::library::transfers::TransferRetry;
use shard::library::Library;
use shard::storage::local::FaultPlan;

fn quick() -> TransferRetry {
    TransferRetry { attempts: 4, base_delay: 0.01, max_delay: 0.02 }
}

fn open(root: &std::path::Path, plan: FaultPlan) -> (Arc<Library>, Arc<Hooked>) {
    let a = Hooked::new(&root.join("storage"), plan);
    let lib = library_on(root, a.clone(), NO_RETRY);
    *lib.transfers.retry.lock().unwrap() = quick();
    (lib, a)
}

fn queue(lib: &Library, bytes: &[u8], name: &str) -> serde_json::Value {
    let (id, recv) = lib.transfers.new_upload_path();
    std::fs::write(&recv, bytes).unwrap();
    lib.transfers.upload(&id, &recv, name, bytes.len() as u64, "", "").unwrap()
}

async fn restored(lib: &Library, fid: &str, dir: &std::path::Path) -> Vec<u8> {
    let out = dir.join("restored.bin");
    lib.restore_to(fid, &out, true).await.unwrap();
    std::fs::read(out).unwrap()
}

fn s(v: &serde_json::Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_string()
}

const IDLE: Duration = Duration::from_secs(10);

#[tokio::test(flavor = "multi_thread")]
async fn upload_resumes_after_app_closes() {
    let d = tempfile::tempdir().unwrap();
    let bytes = data(5500, 3);
    let (lib, a) = open(d.path(), FaultPlan::default());
    let weak = Arc::downgrade(&lib);
    a.set(move |n| {
        if n == 3 {
            if let Some(l) = weak.upgrade() {
                l.transfers.stop_now();
            }
        }
    });
    lib.transfers.start();
    let job = queue(&lib, &bytes, "big.bin");
    assert!(lib.transfers.wait_idle(IDLE).await);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(a.puts(), 3, "stopped after the third piece");
    assert!(lib.list().is_empty(), "not visible until complete");
    lib.close().await;
    drop(lib);

    let (lib2, a2) = open(d.path(), FaultPlan::default()); // next launch
    assert_eq!(lib2.startup_cleanup().await.unwrap()["orphans_removed"], 0, "unfinished pieces kept");
    let jobs = lib2.transfers.list();
    assert_eq!((jobs[0]["state"].clone(), jobs[0]["done_chunks"].clone()), (serde_json::json!("queued"), serde_json::json!(3)));
    lib2.transfers.start();
    assert!(lib2.transfers.wait_idle(IDLE).await);
    assert_eq!(lib2.transfers.get(&s(&job, "id")).unwrap()["state"], "done");
    assert_eq!(a2.puts(), 3, "only the missing pieces were sent");
    assert_eq!(restored(&lib2, &s(&job, "file_id"), d.path()).await, bytes);
    assert_eq!(stored_files(&d.path().join("storage")).len(), 6);
}

#[tokio::test(flavor = "multi_thread")]
async fn transient_errors_retried_then_given_up_then_retry_continues() {
    let d = tempfile::tempdir().unwrap();
    let bytes = data(5500, 4);
    let (lib, _) = open(d.path(), FaultPlan { fail_put_calls: [2, 3, 5].into(), ..Default::default() });
    lib.transfers.start();
    let job = queue(&lib, &bytes, "big.bin");
    assert!(lib.transfers.wait_idle(IDLE).await);
    let f = lib.transfers.get(&s(&job, "id")).unwrap();
    assert_eq!((f["state"].clone(), f["attempt"].clone()), (serde_json::json!("done"), serde_json::json!(3)));
    assert_eq!(restored(&lib, &s(&job, "file_id"), d.path()).await, bytes);
    assert_eq!(stored_files(&d.path().join("storage")).len(), 6, "no duplicates left behind");

    let d2 = tempfile::tempdir().unwrap();
    let (lib, _) = open(d2.path(), FaultPlan { fail_put_calls: [3, 4, 5, 6].into(), ..Default::default() });
    lib.transfers.start();
    let job = queue(&lib, &bytes, "big.bin");
    assert!(lib.transfers.wait_idle(IDLE).await);
    let f = lib.transfers.get(&s(&job, "id")).unwrap();
    assert!(f["state"] == "failed" && s(&f, "error").contains("Retry") && f["done_chunks"] == 2, "{f}");
    lib.transfers.retry_job(&s(&job, "id")).unwrap();
    assert!(lib.transfers.wait_idle(IDLE).await);
    assert_eq!(lib.transfers.get(&s(&job, "id")).unwrap()["state"], "done");
    assert_eq!(restored(&lib, &s(&job, "file_id"), d2.path()).await, bytes);
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_running_and_failed_uploads_clean_up() {
    let d = tempfile::tempdir().unwrap();
    let (lib, a) = open(d.path(), FaultPlan::default());
    let (reached_tx, reached_rx) = std::sync::mpsc::channel::<()>();
    let gate = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
    let g2 = gate.clone();
    let tx = std::sync::Mutex::new(reached_tx);
    a.set(move |n| {
        if n == 3 {
            let _ = tx.lock().unwrap().send(());
            let (m, cv) = &*g2;
            let _ = cv.wait_timeout_while(m.lock().unwrap(), Duration::from_secs(5), |open| !*open).unwrap();
        }
    });
    lib.transfers.start();
    let job = queue(&lib, &data(5500, 5), "big.bin");
    tokio::task::spawn_blocking(move || reached_rx.recv_timeout(Duration::from_secs(5)).unwrap()).await.unwrap();
    assert_eq!(lib.transfers.cancel(&s(&job, "id")).await.unwrap()["cancelling"], true);
    *gate.0.lock().unwrap() = true;
    gate.1.notify_all();
    assert!(lib.transfers.wait_idle(IDLE).await);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(lib.transfers.get(&s(&job, "id")).unwrap()["state"], "cancelled");
    assert!(stored_files(&d.path().join("storage")).is_empty());
    assert!(lib.list().is_empty() && std::fs::read_dir(&lib.transfers.root).unwrap().count() == 0);

    let d2 = tempfile::tempdir().unwrap();
    let (lib, _) = open(d2.path(), FaultPlan { fail_put_calls: [4].into(), ..Default::default() });
    *lib.transfers.retry.lock().unwrap() = TransferRetry { attempts: 1, base_delay: 0.0, max_delay: 0.0 };
    lib.transfers.start();
    let job = queue(&lib, &data(5500, 6), "big.bin");
    assert!(lib.transfers.wait_idle(IDLE).await);
    assert_eq!(lib.transfers.get(&s(&job, "id")).unwrap()["state"], "failed");
    assert_eq!(stored_files(&d2.path().join("storage")).len(), 3);
    lib.transfers.cancel(&s(&job, "id")).await.unwrap();
    assert!(stored_files(&d2.path().join("storage")).is_empty());
    assert_eq!(std::fs::read_dir(&lib.transfers.root).unwrap().count(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn download_jobs_cancel_and_deleted_files() {
    let d = tempfile::tempdir().unwrap();
    let bytes = data(5500, 7);
    let (lib, _) = open(d.path(), FaultPlan::default());
    lib.transfers.start();
    let job = queue(&lib, &bytes, "big.bin");
    assert!(lib.transfers.wait_idle(IDLE).await);
    let dest = d.path().join("saved").join("copy.bin");
    let dl = lib.transfers.download(&s(&job, "file_id"), &dest).unwrap();
    assert!(lib.transfers.wait_idle(IDLE).await);
    assert_eq!(lib.transfers.get(&s(&dl, "id")).unwrap()["state"], "done");
    assert_eq!(std::fs::read(&dest).unwrap(), bytes);
    // the finished download is now a seed for direct transfers
    assert!(lib.peer.seeds.path_for(&s(&job, "file_id")).is_some());

    lib.transfers.close(Some(Duration::from_secs(5))).await; // queue without running, then cancel
    let d2 = lib.transfers.download(&s(&job, "file_id"), &d.path().join("never.bin")).unwrap();
    assert_eq!(lib.transfers.cancel(&s(&d2, "id")).await.unwrap()["state"], "cancelled");
    assert!(!d.path().join("never.bin").exists());

    let d3 = lib.transfers.download(&s(&job, "file_id"), &d.path().join("x.bin")).unwrap();
    lib.delete(&s(&job, "file_id")).await.unwrap();
    lib.transfers.start();
    assert!(lib.transfers.wait_idle(IDLE).await);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(lib.transfers.get(&s(&d3, "id")).unwrap()["error"], "This file was deleted from SharD.");
}

#[tokio::test(flavor = "multi_thread")]
async fn restore_resumes_from_a_partial_file() {
    let d = tempfile::tempdir().unwrap();
    let bytes = data(5500, 8);
    let (lib, a) = open(d.path(), FaultPlan::default());
    lib.transfers.start();
    let job = queue(&lib, &bytes, "big.bin");
    assert!(lib.transfers.wait_idle(IDLE).await);
    let m = lib.store().load(&s(&job, "file_id")).unwrap();
    let part = d.path().join("x.part");
    let stop = |done: u64, _b: u64| if done == 2 { Err(Error::Cancelled) } else { Ok(()) };
    assert!(restore_resumable(&m, a.clone(), &part, NO_RETRY, lib.engine.keyring.clone(), Some(&stop), None).await.is_err());
    let partial = std::fs::read(&part).unwrap();
    assert_eq!(partial.len(), 5500);
    assert_eq!(&partial[..2000], &bytes[..2000]);
    {
        use std::io::{Seek, SeekFrom, Write};
        let mut f = std::fs::OpenOptions::new().write(true).open(&part).unwrap();
        f.seek(SeekFrom::Start(1500)).unwrap();
        f.write_all(b"\x00").unwrap(); // damage piece 2
        f.seek(SeekFrom::End(0)).unwrap();
        f.write_all(b"junk").unwrap();
    }
    let before = a.gets();
    restore_resumable(&m, a.clone(), &part, NO_RETRY, lib.engine.keyring.clone(), None, None).await.unwrap();
    assert_eq!(a.gets() - before, 5, "piece 1 kept, pieces 2-6 fetched");
    assert_eq!(std::fs::read(&part).unwrap(), bytes);
}

#[tokio::test(flavor = "multi_thread")]
async fn lost_source_copy_is_failed_and_cannot_be_retried() {
    let d = tempfile::tempdir().unwrap();
    let (lib, _) = open(d.path(), FaultPlan::default());
    let job = queue(&lib, &data(2000, 9), "a.bin");
    std::fs::remove_file(lib.transfers.src_path(&s(&job, "id"))).unwrap();
    drop(lib);
    let (lib2, _) = open(d.path(), FaultPlan::default());
    assert_eq!(lib2.transfers.get(&s(&job, "id")).unwrap()["state"], "failed");
    assert!(lib2.transfers.retry_job(&s(&job, "id")).unwrap_err().is_storage());
}

#[tokio::test(flavor = "multi_thread")]
async fn background_upload_over_the_api() {
    std::env::set_var("CHUNK_SIZE_BYTES", "1000");
    std::env::set_var("LOCAL_OBJECT_LIMIT_BYTES", "2000");
    let d = tempfile::tempdir().unwrap();
    let st = signed_in(d.path(), shard::storage::discord::Net::new("http://127.0.0.1:9")).await;
    let srv = serve(st.clone(), None).await;
    let lib = st.library().unwrap();
    lib.transfers.start();
    let bytes = data(5500, 10);
    let r = srv.http.post(srv.url("/api/files?name=a/b:report.bin&background=1")).header("X-SharD-Token", APP_TOKEN).body(bytes.clone()).send().await.unwrap();
    assert_eq!(r.status(), 202);
    let job: serde_json::Value = r.json().await.unwrap();
    assert!(job["kind"] == "upload" && job["total_chunks"] == 6 && job["name"] == "b_report.bin");
    assert!(lib.transfers.wait_idle(IDLE).await);
    let (_, jobs) = srv.json(srv.get("/api/transfers")).await;
    assert!(jobs[0]["state"] == "done" && jobs[0]["done_bytes"] == 5500);
    let (_, files) = srv.json(srv.get("/api/files")).await;
    assert!(files[0]["id"] == job["file_id"] && files[0]["name"] == "b_report.bin");
    assert_eq!(restored(&lib, &s(&job, "file_id"), d.path()).await, bytes);
    assert_eq!(std::fs::read_dir(&lib.transfers.root).unwrap().count(), 0, "job files and the source copy removed");
    assert_eq!(srv.post("/api/transfers/clear").send().await.unwrap().status(), 204);
    assert_eq!(srv.json(srv.get("/api/transfers")).await.1, serde_json::json!([]));
    assert_eq!(srv.post("/api/transfers/nope/cancel").send().await.unwrap().status(), 404);
}
