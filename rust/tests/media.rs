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
/// Write a stand-in program: a .cmd on Windows, a shell script elsewhere.
#[cfg(unix)]
fn script(dir: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let p = dir.join(name);
    std::fs::write(&p, format!("#!/bin/sh\n[ \"$1\" = --version ] && {{ echo 2025.11.12; exit 0; }}\n{body}")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

#[cfg(unix)]
fn fake_ytdlp(dir: &std::path::Path, fail: bool) -> std::path::PathBuf {
    let body = if fail {
        "echo 'ERROR: [youtube] dQw4w9WgXcQ: Private video' >&2\nexit 1\n"
    } else {
        "echo 'SHARDI \"18\" \"My Video\"'\n\
         echo '[download] Destination: My Video [dQw4w9WgXcQ].mp4'\n\
         echo SHARDP 50 100 NA\necho SHARDP 100 100 NA\n\
         echo 'fake video bytes fake video bytes fake video bytes' > 'My Video [dQw4w9WgXcQ].mp4'\n\
         echo 'not a real picture' > 'My Video [dQw4w9WgXcQ].webp'\n"
    };
    script(dir, if fail { "fake-yt-dlp-fail" } else { "fake-yt-dlp" }, body)
}

/// The same album as the Windows stand-in below.
#[cfg(unix)]
fn fake_album_ytdlp(dir: &std::path::Path) -> std::path::PathBuf {
    let cover = dir.join("cover.png");
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(64, 36, image::Rgb([200, 10, 10]))).save(&cover).unwrap();
    let mut body = String::from("W=$PWD\necho '[download] Downloading playlist: Album - Record'\n");
    for (n, song) in [(1, "One"), (2, "Two")] {
        body += &format!(
            r#"echo '[download] Downloading item {n} of 3'
echo 'SHARDI "140" "{song}"'
echo SHARDP 100 100 NA
echo 'song {song} song {song} song {song}' > '0{n} - {song}.m4a'
cp '{}' '0{n} - {song}.png'
echo 'SHARDF {{"filepath": "'"$W"'/0{n} - {song}.m4a", "id": "dQw4w9WgXc{n}", "title": "{song} (Official Audio)", "track": "{song}", "artists": ["Band"], "album": "Record", "release_year": 2015, "playlist_index": {n}, "playlist_title": "Album - Record", "n_entries": 3}}'
"#,
            cover.display()
        );
    }
    body += "echo 'ERROR: [youtube] dQw4w9WgXc3: Video unavailable' >&2\nexit 1\n";
    script(dir, "fake-yt-dlp-album", &body)
}

#[cfg(windows)]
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

/// A stand-in yt-dlp for an album: two songs, each announced with the
/// after-move line (a real file path and its tags) and a cover picture.
#[cfg(windows)]
fn fake_album_ytdlp(dir: &std::path::Path) -> std::path::PathBuf {
    let p = dir.join("fake-yt-dlp-album.cmd");
    let cover = dir.join("cover.png");
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(64, 36, image::Rgb([200, 10, 10]))).save(&cover).unwrap();
    let mut lines: Vec<String> = vec![
        "@echo off".into(),
        r#"if "%~1"=="--version" (echo 2025.11.12& exit /b 0)"#.into(),
        r#"set "W=%CD:\=/%""#.into(),
        "echo [download] Downloading playlist: Album - Record".into(),
    ];
    for (n, song) in [(1, "One"), (2, "Two")] {
        lines.extend([
            format!("echo [download] Downloading item {n} of 3"),
            format!(r#"echo SHARDI "140" "{song}""#),
            "echo SHARDP 100 100 NA".into(),
            format!(r#"echo song {song} song {song} song {song}> "0{n} - {song}.m4a""#),
            format!(r#"copy /y "{}" "0{n} - {song}.png" >nul"#, cover.display()),
            format!(
                r#"echo SHARDF {{"filepath": "%W%/0{n} - {song}.m4a", "id": "dQw4w9WgXc{n}", "title": "{song} (Official Audio)", "track": "{song}", "artists": ["Band"], "album": "Record", "release_year": 2015, "playlist_index": {n}, "playlist_title": "Album - Record", "n_entries": 3}}"#
            ),
        ]);
    }
    lines.extend(["echo ERROR: [youtube] dQw4w9WgXc3: Video unavailable 1>&2".into(), "exit /b 1".into()]);
    std::fs::write(&p, lines.join("\r\n") + "\r\n").unwrap();
    p
}

async fn wait_stored(lib: &shard::library::Library, ids: &[String]) {
    for _ in 0..3000 {
        if ids.iter().all(|f| lib.store().exists(f)) && lib.tag_hints.lock().unwrap().is_empty() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let states: Vec<String> = lib.transfers.list().iter().map(|t| format!("{} {} {}/{}", t["state"], t["name"], t["done_chunks"], t["total_chunks"])).collect();
    panic!("imports weren't stored: {states:?}, hints left {}", lib.tag_hints.lock().unwrap().len());
}

#[tokio::test(flavor = "multi_thread")]
async fn youtube_album_import_is_filed_and_tagged() {
    let (d, s) = app().await;
    let imp = s.state.importer.clone();
    let lib = s.state.library().unwrap();
    lib.transfers.start();
    *imp.tools.ytdlp_override.lock().unwrap() = Some(fake_album_ytdlp(d.path()));
    let link = "https://music.youtube.com/playlist?list=OLAK5uy_l1m0thk3g31NmIIz_vMIbWtyv7eZixlH0";
    let (code, v) = s.json(s.post("/api/import").json(&json!({"url": link, "mode": "audio", "quality": "m4a"}))).await;
    assert_eq!(code, 202, "{v}");
    assert_eq!(v["kind"], "album");
    let j = wait_import(&s, v["id"].as_str().unwrap()).await;
    // one song was unavailable: the other two are kept
    assert_eq!(j["state"], "done", "{j}");
    assert_eq!((j["stored"].as_u64(), j["total"].as_u64()), (Some(2), Some(3)), "{j}");
    assert_eq!(j["title"], "Record");
    assert_eq!(j["folder_path"], "Music/Band/Record");
    assert!(j["stage"].as_str().unwrap().contains("1 unavailable"), "{j}");

    let in_folder = |name: &str| lib.list().into_iter().find(|f| f.name == name).map(|f| lib.folders.path_of(&f.folder_id));
    let ids: Vec<String> = lib.transfers.list().iter().map(|t| t["file_id"].as_str().unwrap_or("").to_string()).filter(|x| !x.is_empty()).collect();
    wait_stored(&lib, &ids).await;
    assert_eq!(in_folder("01 - One.m4a").as_deref(), Some("Music/Band/Record"));
    assert_eq!(in_folder("02 - Two.m4a").as_deref(), Some("Music/Band/Record"));
    let tracks = lib.music_tracks();
    let one = tracks.iter().find(|t| t["name"] == "01 - One.m4a").unwrap();
    assert_eq!((one["title"].as_str(), one["artist"].as_str(), one["album"].as_str(), one["album_artist"].as_str()), (Some("One"), Some("Band"), Some("Record"), Some("Band")));
    assert_eq!((one["track"].as_u64(), one["year"].as_u64()), (Some(1), Some(2015)));
    assert!(one["has_thumbnail"].as_bool().unwrap(), "{one}");

    // importing it again reuses the folders (the songs become new versions)
    let (_, v) = s.json(s.post("/api/import").json(&json!({"url": link, "mode": "audio", "quality": "m4a"}))).await;
    wait_import(&s, v["id"].as_str().unwrap()).await;
    assert_eq!(lib.folder_list().iter().filter(|f| f["name"] == "Record").count(), 1);

    // a playlist: its own folder and a SharD playlist in Music
    let (_, v) = s.json(s.post("/api/import").json(&json!({"url": "https://www.youtube.com/playlist?list=PLabc", "mode": "audio", "quality": "m4a"}))).await;
    assert_eq!(v["kind"], "playlist");
    let j = wait_import(&s, v["id"].as_str().unwrap()).await;
    assert_eq!(j["folder_path"], "Music/Record", "{j}");
    let p = lib.playlists.export().into_values().find(|p| p.name == "Record").expect("playlist made");
    assert_eq!(p.files.len(), 2);

    // organize off: straight into the chosen place
    let (_, v) = s.json(s.post("/api/import").json(&json!({"url": link, "mode": "audio", "quality": "m4a", "organize": false}))).await;
    let j = wait_import(&s, v["id"].as_str().unwrap()).await;
    assert_eq!(j["folder_path"], "", "{j}");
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
    // only YouTube videos, playlists and albums
    for bad in ["https://example.com/v.mp4", "--exec calc", "https://www.youtube.com/playlist?list=RDdQw4w9WgXcQ"] {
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

/// The real yt-dlp on this PC against a real YouTube Music album (network,
/// so not run by default: `cargo test --test media -- --ignored real_album`).
/// Stops after three songs, which also checks that a cancel keeps them.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn real_album_import() {
    let (_d, s) = app().await;
    let imp = s.state.importer.clone();
    let lib = s.state.library().unwrap();
    lib.transfers.start();
    assert!(imp.tools.find(&shard::media::ytdlp::YTDLP).is_some(), "needs yt-dlp on PATH");
    let link = "https://music.youtube.com/browse/MPREb_gTAcphH99wE";
    let (code, v) = s.json(s.post("/api/import").json(&json!({"url": link, "mode": "audio", "quality": "m4a"}))).await;
    assert_eq!(code, 202, "{v}");
    let id = v["id"].as_str().unwrap().to_string();
    let mut last = Value::Null;
    for _ in 0..1200 {
        let (_, v) = s.json(s.get("/api/import")).await;
        last = v["jobs"].as_array().unwrap().iter().find(|j| j["id"] == id).unwrap().clone();
        if last["stored"].as_u64().unwrap_or(0) >= 3 || last["state"] == "failed" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
    eprintln!("{last}");
    assert!(last["stored"].as_u64().unwrap_or(0) >= 3, "{last}");
    s.json(s.post(&format!("/api/import/{id}/cancel"))).await;
    let j = wait_import(&s, &id).await;
    eprintln!("{j}");
    assert_eq!(j["state"], "cancelled");
    // the test storage uses tiny pieces, so only wait for the first song
    let first_id: Vec<String> = lib.transfers.list().iter().filter(|t| t["name"].as_str().is_some_and(|n| n.starts_with("01 - "))).map(|t| t["file_id"].as_str().unwrap().to_string()).collect();
    for _ in 0..3000 {
        if lib.store().exists(&first_id[0]) && !lib.tag_hints.lock().unwrap().contains_key(&first_id[0]) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    eprintln!("media: {:?}", lib.store().load(&first_id[0]).unwrap().media);
    let tracks = lib.music_tracks();
    for t in &tracks {
        eprintln!("{} | {} | {} | {} | #{} | {} | {}s | cover {}", t["path"], t["name"], t["title"], t["artist"], t["track"], t["album"], t["duration"], t["has_thumbnail"]);
    }
    let first = tracks.iter().find(|t| t["track"] == 1).expect("track 1");
    assert_eq!(first["album"], "Royalty Free Music Library V2 (50 Songs)");
    assert_eq!(first["path"], "Music/Royalty Free Music/Royalty Free Music Library V2 (50 Songs)");
    assert!(first["has_thumbnail"].as_bool().unwrap() && first["duration"].as_f64().unwrap() > 10.0, "{first}");
}

// --- a phone asks, a computer imports -----------------------------------------------------------

/// Two devices of one person on one Discord server: a "phone" and a computer.
async fn phone_and_computer(f: &FakeDiscord, d: &std::path::Path) -> (Server, Server) {
    let computer = pc(f, &d.join("computer")).await;
    connect(&computer).await;
    let phone = pc(f, &d.join("phone")).await;
    phone.state.phone.store(true, std::sync::atomic::Ordering::Relaxed);
    let (one, two) = (computer.state.library().unwrap(), phone.state.library().unwrap());
    let key = one.keyring().primary();
    two.keyring().add((*key).clone()).unwrap();
    two.keyring().set_primary(&key.key_id).unwrap();
    connect(&phone).await;
    let fast = std::time::Duration::from_millis(100);
    let pace = shard::peer::errand::Pace { every: fast, settle: fast, yield_for: fast };
    *phone.state.errands.pace.lock().unwrap() = pace;
    *one.peer.errand_pace.lock().unwrap() = pace;
    *one.peer.importer.lock().unwrap() = Some(std::sync::Arc::downgrade(&computer.state.importer));
    one.transfers.start();
    (phone, computer)
}

fn notes(f: &FakeDiscord) -> usize {
    let id = f.s().guild_channels.iter().find(|c| c["name"] == "shard-peers").map(|c| c["id"].as_str().unwrap().to_string());
    id.map_or(0, |id| f.messages(&id))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_imports_through_a_computer() {
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    let (phone, computer) = phone_and_computer(&f, d.path()).await;
    let (one, two) = (computer.state.library().unwrap(), phone.state.library().unwrap());
    upload(&computer, "older.txt", b"from before", "").await; // not part of this import
    *computer.state.importer.tools.ytdlp_override.lock().unwrap() = Some(fake_album_ytdlp(d.path()));
    let link = "https://music.youtube.com/playlist?list=OLAK5uy_l1m0thk3g31NmIIz_vMIbWtyv7eZixlH0";
    let (code, v) = phone.json(phone.post("/api/import").json(&json!({"url": link, "mode": "audio", "quality": "m4a"}))).await;
    assert_eq!(code, 202, "{v}");
    assert_eq!((v["state"].as_str(), v["kind"].as_str()), (Some("queued"), Some("album")));
    assert_eq!(notes(&f), 1);
    // the phone was closed and opened again: it finds its request
    phone.state.errands.forget();
    assert_eq!(phone.state.errands.resume(&two).await.unwrap(), 1);
    // a phone never answers requests, a computer does
    two.peer.poll_once().await.unwrap();
    assert_eq!(one.peer.poll_once().await.unwrap(), 1);
    let j = wait_import(&phone, v["id"].as_str().unwrap()).await;
    assert_eq!(j["state"], "done", "{j}");
    assert_eq!((j["title"].as_str(), j["stage"].as_str(), j["folder_path"].as_str()), (Some("Record"), Some("2 of 3 in your library"), Some("Music/Band/Record")), "{j}");
    assert_eq!(notes(&f), 0, "the request is deleted");
    let track = two.music_tracks().into_iter().find(|t| t["name"] == "01 - One.m4a").expect("on the phone");
    assert_eq!((track["title"].as_str(), track["album"].as_str()), (Some("One"), Some("Record")));
    let file = two.list().into_iter().find(|x| x.name == "01 - One.m4a").unwrap();
    assert_eq!(two.folders.path_of(&file.folder_id), "Music/Band/Record");
    assert!(!two.list().iter().any(|x| x.name == "older.txt"), "only what is new was read");
    let r = phone.get(&format!("/api/files/{}/stream", file.id)).send().await.unwrap();
    assert!(r.text().await.unwrap().starts_with("song One"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_import_can_fail_or_be_cancelled() {
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    let (phone, computer) = phone_and_computer(&f, d.path()).await;
    let one = computer.state.library().unwrap();
    let ask = |url: &'static str| phone.json(phone.post("/api/import").json(&json!({"url": url})));
    assert_eq!(ask("https://example.com/v.mp4").await.0, 400);
    // a computer without yt-dlp says so
    *computer.state.importer.tools.ytdlp_override.lock().unwrap() = Some(d.path().join("missing.exe"));
    let (_, v) = ask("https://youtu.be/dQw4w9WgXcQ").await;
    one.peer.poll_once().await.unwrap();
    let j = wait_import(&phone, v["id"].as_str().unwrap()).await;
    assert!(j["state"] == "failed" && j["error"].as_str().unwrap().contains("Get yt-dlp"), "{j}");
    // YouTube's own refusal comes back too
    *computer.state.importer.tools.ytdlp_override.lock().unwrap() = Some(fake_ytdlp(d.path(), true));
    let (_, v) = ask("https://youtu.be/dQw4w9WgXcQ").await;
    one.peer.poll_once().await.unwrap();
    let j = wait_import(&phone, v["id"].as_str().unwrap()).await;
    assert!(j["state"] == "failed" && j["error"].as_str().unwrap().to_lowercase().contains("private"), "{j}");
    // cancelled before a computer saw it: nothing is left to do
    let (_, v) = ask("https://youtu.be/dQw4w9WgXcQ").await;
    let (code, j) = phone.json(phone.post(&format!("/api/import/{}/cancel", v["id"].as_str().unwrap()))).await;
    assert!(code == 200 && j["state"] == "cancelled", "{code} {j}");
    assert_eq!((notes(&f), one.peer.poll_once().await.unwrap()), (0, 0));
}
