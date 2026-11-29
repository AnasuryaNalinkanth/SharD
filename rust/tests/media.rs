//! Music library, playlists, torrent-style streaming sources and YouTube
//! import (with a stand-in yt-dlp), through the HTTP API.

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

async fn up(s: &Server, name: &str, body: &[u8]) -> Value {
    let r = s.http.post(s.url(&format!("/api/files?name={}", shard::app::oauth::urlencode(name)))).header("X-SharD-Token", APP_TOKEN).body(body.to_vec()).send().await.unwrap();
    assert_eq!(r.status(), 201, "{}", r.text().await.unwrap());
    r.json().await.unwrap()
}

fn frame(id: &str, data: &[u8]) -> Vec<u8> {
    let mut f = id.as_bytes().to_vec();
    f.extend_from_slice(&(data.len() as u32).to_be_bytes());
    f.extend_from_slice(&[0, 0]);
    f.extend_from_slice(data);
    f
}

/// An MP3 with an ID3v2.3 tag (title, artist, album, track, PNG cover) and
/// `frames` silent 128 kbit/s frames.
fn mp3(title: &str, artist: &str, album: &str, track: u32, frames: usize) -> Vec<u8> {
    let mut apic = b"\0image/png\0\x03\0".to_vec();
    apic.extend(png(40, 40));
    let t = |s: &str| [b"\0".to_vec(), s.as_bytes().to_vec()].concat();
    let body = [
        frame("TIT2", &t(title)),
        frame("TPE1", &t(artist)),
        frame("TALB", &t(album)),
        frame("TRCK", &t(&format!("{track}/10"))),
        frame("APIC", &apic),
    ]
    .concat();
    let n = body.len() as u32;
    let mut out = b"ID3\x03\0\0".to_vec();
    out.extend_from_slice(&[((n >> 21) & 0x7f) as u8, ((n >> 14) & 0x7f) as u8, ((n >> 7) & 0x7f) as u8, (n & 0x7f) as u8]);
    out.extend(body);
    for _ in 0..frames {
        let mut f = vec![0u8; 417];
        f[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0x00]);
        out.extend(f);
    }
    out
}

async fn tracks(s: &Server) -> Value {
    let (c, v) = s.json(s.get("/api/music")).await;
    assert_eq!(c, 200, "{v}");
    v
}

#[tokio::test(flavor = "multi_thread")]
async fn tags_read_at_upload_and_by_scan() {
    let (_d, s) = app().await;
    let a = up(&s, "x.mp3", &mp3("Teardrop", "Massive Attack", "Mezzanine", 3, 50)).await;
    up(&s, "Daft Punk - One More Time.mp3", &[0u8; 300]).await; // no tags: name guessed
    up(&s, "notes.txt", b"not music").await;
    let v = tracks(&s).await;
    let list = v["tracks"].as_array().unwrap();
    assert_eq!(list.len(), 2);
    let t = list.iter().find(|t| t["id"] == a["id"]).unwrap();
    assert_eq!((t["title"].as_str(), t["artist"].as_str(), t["album"].as_str(), t["track"].as_u64()), (Some("Teardrop"), Some("Massive Attack"), Some("Mezzanine"), Some(3)));
    assert!((t["duration"].as_f64().unwrap() - 50.0 * 417.0 * 8.0 / 128_000.0).abs() < 0.01);
    assert_eq!(t["has_thumbnail"], true, "cover art becomes the thumbnail");
    let g = list.iter().find(|t| t["id"] != a["id"]).unwrap();
    assert_eq!((g["title"].as_str(), g["artist"].as_str()), (Some("One More Time"), Some("Daft Punk")));

    // a file stored before tags were read (an older SharD): read by a scan,
    // fetching only its pieces
    let lib = s.state.library().unwrap();
    let id = a["id"].as_str().unwrap();
    lib.set_meta(id, |m| m.media = None).unwrap();
    lib.thumbs.delete(id);
    assert_eq!(tracks(&s).await["pending"], 1);
    let mut ok = false;
    for _ in 0..100 {
        let v = tracks(&s).await;
        if v["pending"] == 0 && !v["scanning"].as_bool().unwrap() {
            let t = v["tracks"].as_array().unwrap().iter().find(|t| t["id"] == a["id"]).unwrap().clone();
            assert_eq!(t["album"], "Mezzanine");
            assert_eq!(t["has_thumbnail"], true);
            ok = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(ok, "scan finished");
    // the tags are in the manifest, so they travel with the file-list backup
    assert!(lib.store().load(id).unwrap().to_json().contains("\"Mezzanine\""));
}

#[tokio::test(flavor = "multi_thread")]
async fn playlists() {
    let (_d, s) = app().await;
    let a = up(&s, "a.mp3", &mp3("A", "X", "Y", 1, 2)).await;
    let b = up(&s, "b.mp3", &mp3("B", "X", "Y", 2, 2)).await;
    let c = up(&s, "c.mp3", &mp3("C", "X", "Y", 3, 2)).await;
    let ids = |v: &Value| v["tracks"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect::<Vec<_>>();
    let (code, p) = s.json(s.post("/api/playlists").json(&json!({"name": "Road trip", "files": [a["id"], b["id"]]}))).await;
    assert_eq!(code, 201, "{p}");
    let pid = p["id"].as_str().unwrap().to_string();
    let (_, p) = s.json(s.post(&format!("/api/playlists/{pid}/tracks")).json(&json!({"add": [c["id"]], "order": [c["id"], a["id"]]}))).await;
    assert_eq!(ids(&p), vec![c["id"].as_str().unwrap(), a["id"].as_str().unwrap(), b["id"].as_str().unwrap()]);
    let (code, _) = s.json(s.post(&format!("/api/playlists/{pid}/tracks")).json(&json!({"add": ["../../etc"]}))).await;
    assert_eq!(code, 400);
    let (_, p) = s.json(s.req(reqwest::Method::PATCH, &format!("/api/playlists/{pid}")).json(&json!({"name": "Drive"}))).await;
    assert_eq!(p["name"], "Drive");
    // deleting a song for good takes it out of playlists
    s.json(s.req(reqwest::Method::DELETE, &format!("/api/files/{}", b["id"].as_str().unwrap()))).await;
    let (_, p) = s.json(s.get(&format!("/api/playlists/{pid}"))).await;
    assert_eq!(p["count"], 2);
    let (_, all) = s.json(s.get("/api/playlists")).await;
    assert_eq!(all.as_array().unwrap().len(), 1);
    assert_eq!(s.json(s.req(reqwest::Method::DELETE, &format!("/api/playlists/{pid}"))).await.0, 204);
    assert_eq!(s.json(s.get(&format!("/api/playlists/{pid}"))).await.0, 404);
}

#[tokio::test(flavor = "multi_thread")]
async fn streaming_prefers_the_local_copy_and_shows_pieces() {
    let (d, s) = app().await;
    let bytes = data(9_500, 7);
    let f = up(&s, "clip.mp4", &bytes).await;
    let id = f["id"].as_str().unwrap();
    let lib = s.state.library().unwrap();
    // Discord pieces: a range covers piece 2, read-ahead fetches the next ones
    let r = s.get(&format!("/api/files/{id}/stream")).header("Range", "bytes=2000-2499").send().await.unwrap();
    assert_eq!(r.status(), 206);
    assert_eq!(&r.bytes().await.unwrap()[..], &bytes[2000..2500]);
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let (_, p) = s.json(s.get(&format!("/api/files/{id}/pieces"))).await;
    assert_eq!(p["count"], 10);
    let have: Vec<u64> = p["have"].as_array().unwrap().iter().map(|x| x.as_u64().unwrap()).collect();
    assert!(have.contains(&2) && have.contains(&3) && have.contains(&4), "{p}");
    assert!(p["sources"]["storage"].as_u64().unwrap() > 0);
    assert_eq!(p["local"], false);

    // with an unchanged copy on this PC, pieces come from disk (checked)
    let copy = write(d.path(), "clip-copy.mp4", &bytes);
    lib.peer.seeds.add(id, &copy);
    lib.chunk_cache.forget(id);
    let r = s.get(&format!("/api/files/{id}/stream")).header("Range", "bytes=7000-7999").send().await.unwrap();
    assert_eq!(&r.bytes().await.unwrap()[..], &bytes[7000..8000]);
    let (_, p) = s.json(s.get(&format!("/api/files/{id}/pieces"))).await;
    assert_eq!(p["local"], true);
    assert!(p["sources"]["local"].as_u64().unwrap() >= 1000, "{p}");

    // a copy edited since is not trusted: its piece fails the check and storage is used
    let mut bad = bytes.clone();
    bad[8100] ^= 1;
    let edited = shard::manifest::ChunkEntry { ..lib.store().load(id).unwrap().chunks[8].clone() };
    let tmp = write(d.path(), "edited.bin", &bad);
    assert!(shard::engine::streaming::read_local_piece(&tmp, &edited).is_none());
    assert!(shard::engine::streaming::read_local_piece(&copy, &edited).is_some());
}

/// A stand-in yt-dlp: answers --version, prints the lines SharD reads and
/// writes a video and its thumbnail into the folder it runs in.
fn fake_ytdlp(dir: &std::path::Path, fail: bool) -> std::path::PathBuf {
    let p = dir.join("fake-yt-dlp.cmd");
    let body = if fail {
        "@echo off\r\nif \"%~1\"==\"--version\" (echo 2025.11.12& exit /b 0)\r\necho ERROR: [youtube] dQw4w9WgXcQ: Private video 1>&2\r\nexit /b 1\r\n".to_string()
    } else {
        "@echo off\r\nif \"%~1\"==\"--version\" (echo 2025.11.12& exit /b 0)\r\n\
         echo SHARDI \"18\" \"My Video\"\r\n\
         echo [download] Destination: My Video [dQw4w9WgXcQ].mp4\r\n\
         echo SHARDP 50 100 NA\r\n\
         echo SHARDP 100 100 NA\r\n\
         echo fake video bytes fake video bytes fake video bytes> \"My Video [dQw4w9WgXcQ].mp4\"\r\n\
         echo not a real picture> \"My Video [dQw4w9WgXcQ].webp\"\r\n\
         exit /b 0\r\n"
            .to_string()
    };
    std::fs::write(&p, body).unwrap();
    p
}

async fn wait_import(s: &Server, id: &str) -> Value {
    for _ in 0..200 {
        let (_, v) = s.json(s.get("/api/import")).await;
        let j = v["jobs"].as_array().unwrap().iter().find(|j| j["id"] == id).unwrap().clone();
        if ["done", "failed", "cancelled"].contains(&j["state"].as_str().unwrap()) {
            return j;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("import didn't finish");
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn youtube_import_with_a_stand_in_ytdlp() {
    let (d, s) = app().await;
    let imp = s.state.importer.clone();
    s.state.library().unwrap().transfers.start();
    // no yt-dlp yet: a clear message
    *imp.tools.ytdlp_override.lock().unwrap() = Some(d.path().join("missing.exe"));
    let (code, v) = s.json(s.post("/api/import").json(&json!({"url": "https://youtu.be/dQw4w9WgXcQ"}))).await;
    assert_eq!(code, 400, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("yt-dlp"));
    *imp.tools.ytdlp_override.lock().unwrap() = Some(fake_ytdlp(d.path(), false));
    // only single YouTube video links
    for bad in ["https://example.com/v.mp4", "--exec calc", "https://www.youtube.com/playlist?list=PLx"] {
        let (code, v) = s.json(s.post("/api/import").json(&json!({"url": bad}))).await;
        assert_eq!(code, 400, "{bad}: {v}");
    }
    let (code, v) = s.json(s.post("/api/import").json(&json!({"url": "https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=3", "mode": "video", "quality": "720"}))).await;
    assert_eq!(code, 202, "{v}");
    let j = wait_import(&s, v["id"].as_str().unwrap()).await;
    assert_eq!(j["state"], "done", "{j}");
    assert_eq!(j["title"], "My Video");
    // handed to a normal upload job, stored under a clean name
    let lib = s.state.library().unwrap();
    let fid = j["file_id"].as_str().unwrap().to_string();
    let mut stored = false;
    for _ in 0..200 {
        if lib.store().exists(&fid) {
            stored = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let (_, jobs) = s.json(s.get("/api/transfers")).await;
    assert!(stored, "{jobs}");
    let f = lib.get(&fid).unwrap();
    assert_eq!(f.name, "My Video.mp4");
    assert!(f.size > 20);
    // the work folder is gone
    let staging = lib.engine.staging_root.clone();
    assert!(!std::fs::read_dir(&staging).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with(".yt-")));

    // yt-dlp's error comes back readable
    *imp.tools.ytdlp_override.lock().unwrap() = Some(fake_ytdlp(d.path(), true));
    let (_, v) = s.json(s.post("/api/import").json(&json!({"url": "https://youtu.be/dQw4w9WgXcQ", "mode": "audio", "quality": "m4a"}))).await;
    let j = wait_import(&s, v["id"].as_str().unwrap()).await;
    assert_eq!(j["state"], "failed");
    assert!(j["error"].as_str().unwrap().contains("private"), "{j}");
}
