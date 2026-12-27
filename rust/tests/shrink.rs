//! Smaller copies of videos, through the API with a real FFmpeg. Skipped
//! where FFmpeg isn't on the PATH.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use common::*;
use serde_json::{json, Value};

fn on_path(name: &str) -> Option<PathBuf> {
    let exe = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(&exe)).find(|p| p.is_file())
}

/// Put FFmpeg where SharD keeps its helpers; false when there is none.
fn helpers(root: &Path) -> bool {
    let tools = root.join("tools");
    std::fs::create_dir_all(&tools).unwrap();
    for name in ["ffmpeg", "ffprobe"] {
        let Some(from) = on_path(name) else {
            eprintln!("no {name} on the PATH: skipped");
            return false;
        };
        let to = tools.join(if cfg!(target_os = "macos") { name.to_string() } else { format!("{name}.exe") });
        #[cfg(unix)]
        std::os::unix::fs::symlink(from, to).unwrap();
        #[cfg(windows)]
        std::fs::copy(from, to).map(|_| ()).unwrap();
    }
    true
}

/// Three seconds of moving picture with a tone and a place in its tags.
fn video(dir: &Path) -> Vec<u8> {
    let to = dir.join("made.mp4");
    let made = Command::new("ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-i", "testsrc2=s=640x360:r=30:d=3", "-f", "lavfi", "-i", "sine=d=3", "-c:v", "libx264", "-preset", "ultrafast", "-crf", "12"])
        .args(["-pix_fmt", "yuv420p", "-c:a", "aac", "-metadata", "title=SECRETPLACE"])
        .arg(&to)
        .status()
        .unwrap();
    assert!(made.success());
    std::fs::read(to).unwrap()
}

async fn post(s: &Server, path: &str, body: Value) -> (u16, Value) {
    s.json(s.post(path).json(&body)).await
}

async fn item(s: &Server, id: &str) -> Option<Value> {
    let (code, v) = s.json(s.get("/api/shrink")).await;
    assert_eq!(code, 200, "{v}");
    v["items"].as_array().unwrap().iter().find(|i| i["id"] == id).cloned()
}

/// Wait until the video is in one of these states.
async fn until(s: &Server, id: &str, states: &[&str]) -> Value {
    for _ in 0..1200 {
        let i = item(s, id).await.expect("still on the list");
        if states.contains(&i["state"].as_str().unwrap()) {
            return i;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("never became {states:?}: {:?}", item(s, id).await);
}

fn work_folders(s: &Server) -> usize {
    let staging = s.state.library().unwrap().engine.staging_root.clone();
    std::fs::read_dir(staging).map_or(0, |d| d.flatten().filter(|e| e.file_name().to_string_lossy().starts_with(".shrink-")).count())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stored_video_gets_a_smaller_copy() {
    let root = tempfile::tempdir().unwrap();
    if !helpers(root.path()) {
        return;
    }
    let fake = FakeDiscord::start().await;
    let s = pc(&fake, root.path()).await;
    connect(&s).await;
    let original = video(root.path());
    let stored = upload(&s, "holiday.mp4", &original, "").await;
    let note = upload(&s, "note.txt", b"hello", "").await;

    let (code, v) = post(&s, "/api/shrink", json!({"ids": [note["id"]]})).await;
    assert_eq!(code, 400, "{v}");

    // twice is once
    for _ in 0..2 {
        assert_eq!(post(&s, "/api/shrink", json!({"ids": [stored["id"]]})).await.0, 202);
    }
    let (_, all) = s.json(s.get("/api/shrink")).await;
    assert_eq!(all["items"].as_array().unwrap().len(), 1);
    assert_eq!(all["ready"], true, "{all}");
    let id = all["items"][0]["id"].as_str().unwrap().to_string();
    let i = until(&s, &id, &["ready", "failed"]).await;
    assert_eq!((i["source"]["width"].as_u64(), i["source"]["height"].as_u64()), (Some(640), Some(360)), "{i}");

    let limit = original.len() / 4;
    let wishes = json!({"limit": limit, "gpu": false});
    let (code, plans) = post(&s, "/api/shrink/plan", json!({"ids": [id], "wishes": wishes})).await;
    assert_eq!(code, 200);
    assert!(plans[&id]["plan"]["estimate"].as_u64().unwrap() <= limit as u64, "{plans}");
    assert_eq!(post(&s, "/api/shrink/start", json!({"ids": [id], "wishes": wishes})).await.0, 202);
    let done = until(&s, &id, &["done", "failed"]).await;
    assert_eq!(done["state"], "done", "{done}");
    assert!(done["smaller"]["bytes"].as_u64().unwrap() <= limit as u64, "{done}");
    assert_eq!(s.get(&format!("/api/shrink/{id}/picture")).send().await.unwrap().status(), 200);

    // saved to a folder, downloaded, and handed to the clipboard: the same file
    let dest = root.path().join("saved.mp4");
    let (_, v) = post(&s, "/api/desktop/shrunk", json!({"ids": [id], "dest": dest})).await;
    assert_eq!(v["ok"], true, "{v}");
    let saved = std::fs::read(&dest).unwrap();
    assert_eq!(saved.len() as u64, done["smaller"]["bytes"].as_u64().unwrap());
    assert!(!saved.windows(11).any(|w| w == b"SECRETPLACE"), "tags are gone");
    assert_eq!(s.get(&format!("/api/shrink/{id}/file")).send().await.unwrap().bytes().await.unwrap(), saved);
    let (_, v) = post(&s, "/api/desktop/shrunk", json!({"ids": [id]})).await;
    let held = PathBuf::from(v["files"][0]["path"].as_str().unwrap());
    assert_eq!(held.file_name().unwrap().to_str(), done["smaller"]["name"].as_str(), "it's pasted under its own name");
    assert_eq!(std::fs::read(held).unwrap(), saved);

    // added to SharD beside the original, which is as it was
    let (code, job) = post(&s, &format!("/api/shrink/{id}/store"), json!({})).await;
    assert_eq!(code, 202, "{job}");
    let lib = s.state.library().unwrap();
    lib.transfers.start();
    assert!(lib.transfers.wait_idle(Duration::from_secs(20)).await);
    let (_, files) = s.json(s.get("/api/files")).await;
    let names: Vec<&str> = files.as_array().unwrap().iter().map(|f| f["name"].as_str().unwrap()).collect();
    assert!(names.len() == 3 && names.contains(&done["smaller"]["name"].as_str().unwrap()), "{names:?}");
    let back = s.get(&format!("/api/files/{}/content", stored["id"].as_str().unwrap())).send().await.unwrap();
    assert_eq!(back.status(), 200);

    assert_eq!(work_folders(&s), 1);
    assert_eq!(s.req(reqwest::Method::DELETE, &format!("/api/shrink/{id}")).send().await.unwrap().status(), 204);
    assert!(item(&s, &id).await.is_none());
    assert_eq!(work_folders(&s), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_video_from_this_computer_is_never_stored() {
    let root = tempfile::tempdir().unwrap();
    if !helpers(root.path()) {
        return;
    }
    let fake = FakeDiscord::start().await;
    let s = pc(&fake, root.path()).await;
    connect(&s).await;
    let original = video(root.path());
    let send = |name: &str, body: Vec<u8>| s.post(&format!("/api/shrink/upload?name={name}")).body(body);

    // not a video at all
    let (code, v) = s.json(send("fake.mp4", b"#EXTM3U\nfile:///etc/passwd\n".to_vec())).await;
    assert_eq!(code, 202, "{v}");
    let bad = until(&s, v["id"].as_str().unwrap(), &["ready", "failed"]).await;
    assert_eq!(bad["state"], "failed", "{bad}");

    let (_, v) = s.json(send("clip.mp4", original)).await;
    let id = v["id"].as_str().unwrap().to_string();
    // pressed before it was read, then stopped, then started again with other choices
    post(&s, "/api/shrink/start", json!({"ids": [id], "wishes": {"codec": "h265", "gpu": false}})).await;
    let (code, v) = post(&s, &format!("/api/shrink/{id}/stop"), json!({})).await;
    assert_eq!(code, 204, "{v}");
    let i = until(&s, &id, &["ready"]).await;
    assert!(i["smaller"].is_null() && i["error"].is_null(), "{i}");
    let wishes = json!({"quality": "low", "side": 180, "fps": 15.0, "sound": false, "gpu": false, "start": 1.0, "end": 2.0});
    post(&s, "/api/shrink/start", json!({"ids": [id], "wishes": wishes})).await;
    let done = until(&s, &id, &["done", "failed"]).await;
    let plan = &done["smaller"]["plan"];
    assert_eq!((plan["width"].as_u64(), plan["height"].as_u64()), (Some(320), Some(180)), "{done}");

    let (_, files) = s.json(s.get("/api/files")).await;
    assert!(!files.to_string().contains("clip"), "{files}");
    assert_eq!(work_folders(&s), 2);
    s.state.shrinker.clear().await;
    assert_eq!(work_folders(&s), 0, "signing out leaves nothing behind");
}
