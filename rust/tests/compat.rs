//! Rust <-> Python compatibility, with the real Python build (backend/.venv):
//! a library made by Python opens, lists and restores in Rust, its index
//! backup restores into a fresh Rust library, its link fragments and peer
//! keys open; then Rust writes to the same library and Python reads it all
//! back; and a Python PC serves a direct-transfer piece to a Rust PC.
//! Skipped (with a note) when the Python venv isn't there.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use shard::crypto::{Keyring, MasterKey};
use shard::engine::{FileEngine, RetryPolicy};
use shard::library::Library;
use shard::manifest::ManifestStore;
use shard::storage::discord::Net;
use shard::storage::local::LocalStorage;
use shard::storage::DynStorage;
use shard::util;

fn python() -> Option<(PathBuf, PathBuf)> {
    let backend = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("backend");
    let py = backend.join(".venv").join("Scripts").join("python.exe");
    (py.is_file()).then_some((py, backend))
}

fn run_py(args: &[&str]) -> String {
    let (py, backend) = python().unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("compat").join("python_side.py");
    let out = Command::new(py).arg(script).args(args).current_dir(&backend).env("PYTHONPATH", &backend).output().expect("python");
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "python {args:?} failed:\n{text}");
    text
}

fn open(root: &Path) -> Arc<Library> {
    let user = root.join("users").join("123456789012345678");
    let fake: DynStorage = Arc::new(LocalStorage::named(&root.join("fakediscord"), 2000, "discord").unwrap());
    let local: DynStorage = Arc::new(LocalStorage::new(&user.join("storage"), 2000).unwrap());
    let engine = FileEngine::new(
        fake,
        ManifestStore::open(&user.join("manifests")).unwrap(),
        1000,
        &user.join("staging"),
        RetryPolicy::default(),
        vec![local],
        Some(Arc::new(Keyring::open(&user.join("keys")).unwrap())),
        true,
    )
    .unwrap();
    let lib = Library::with_engine(&user, Net::new("http://127.0.0.1:9"), engine).unwrap();
    lib.set_backup(Some(Arc::new(LocalStorage::new(&root.join("index"), 8 * 1024 * 1024).unwrap())));
    lib
}

#[tokio::test(flavor = "multi_thread")]
async fn python_library_opens_in_rust_and_back() {
    if python().is_none() {
        eprintln!("skipped: no backend/.venv (Python build) to compare with");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    run_py(&["make", &root.to_string_lossy()]);
    let expect: Value = serde_json::from_str(&std::fs::read_to_string(root.join("expect.json")).unwrap()).unwrap();
    let lib = open(root);

    // every Python file restores byte-identical in Rust
    let files = expect["files"].as_object().unwrap();
    for (fid, f) in files {
        let out = root.join("rs-restored").join(fid);
        std::fs::create_dir_all(out.parent().unwrap()).unwrap();
        lib.restore_to(fid, &out, true).await.unwrap_or_else(|e| panic!("{fid}: {e}"));
        assert_eq!(util::sha256_file(&out).unwrap(), f["sha256"].as_str().unwrap(), "{}", f["name"]);
    }
    // listing, versions, trash, folders, albums, thumbnails, activity
    let listed: Vec<String> = lib.list().iter().map(|i| i.id.clone()).collect();
    let current = expect["current_one"].as_str().unwrap();
    assert!(listed.contains(&current.to_string()));
    assert_eq!(lib.versions(current).len(), 1, "the older one.txt is a version");
    assert!(!listed.contains(&expect["trashed"].as_str().unwrap().to_string()));
    let trash = lib.search(&shard::library::Search { trash: true, ..Default::default() }).unwrap();
    assert_eq!(trash.len(), 1);
    let multi = lib.list().into_iter().find(|i| i.name == "multi.bin").unwrap();
    assert_eq!(multi.path, "Trip/Day 1");
    assert_eq!(multi.chunks, 5);
    let photo = lib.list().into_iter().find(|i| i.name == "Photo é.png").unwrap();
    assert!(photo.has_thumbnail && photo.kind == "image");
    let album = lib.album(expect["album"].as_str().unwrap()).unwrap();
    assert_eq!(album["count"], 1);
    let texts: Vec<String> = lib.activity.entries().iter().map(|e| util::as_str(e.get("text")).to_string()).collect();
    assert!(texts.iter().any(|t| t == "Python made a link"), "{texts:?}");
    assert_eq!(lib.keyring().primary().recovery_key(), expect["recovery_key"].as_str().unwrap());
    let health = lib.engine.check_file(&multi.id).await.unwrap();
    assert!(health.ok());

    // the Python index backup restores into a fresh Rust library with the recovery key
    let fresh = root.join("rs-fresh");
    let kr = Arc::new(Keyring::open(&fresh.join("keys")).unwrap());
    kr.add(MasterKey::from_recovery_key(expect["recovery_key"].as_str().unwrap()).unwrap()).unwrap();
    let fake: DynStorage = Arc::new(LocalStorage::named(&root.join("fakediscord"), 2000, "discord").unwrap());
    let engine = FileEngine::new(fake, ManifestStore::open(&fresh.join("manifests")).unwrap(), 1000, &fresh.join("staging"), RetryPolicy::default(), vec![], Some(kr), true).unwrap();
    let flib = Library::with_engine(&fresh, Net::new("http://127.0.0.1:9"), engine).unwrap();
    flib.set_backup(Some(Arc::new(LocalStorage::new(&root.join("index"), 8 * 1024 * 1024).unwrap())));
    let report = flib.backup().unwrap().restore().await.unwrap();
    let remote = files.len(); // every Python file went to the "discord" provider
    assert_eq!(report.restored, remote, "{report:?}");
    assert!(report.folders >= 2 && report.albums == 1 && report.activity >= 2, "{report:?}");
    let multi2 = flib.get(&multi.id).unwrap();
    assert_eq!(multi2.path, "Trip/Day 1");
    let out = fresh.join("multi.bin");
    flib.restore_to(&multi.id, &out, true).await.unwrap();
    assert_eq!(util::sha256_file(&out).unwrap(), multi.sha256);

    // link fragments, bundle, SharD ID and peer keys made by Python
    let key = hex::decode(expect["link_key"].as_str().unwrap()).unwrap();
    use shard::sharing::link_keys::unlock;
    assert_eq!(unlock(expect["password_fragment"].as_str().unwrap(), Some("correct horse battery"), &[]).unwrap(), key);
    assert_eq!(unlock(expect["person_fragment"].as_str().unwrap(), None, &lib.keyring().all()).unwrap(), key);
    assert_eq!(shard::sharing::link_keys::my_id(&lib.keyring().primary(), "Me"), expect["my_id"].as_str().unwrap());
    let bundle = shard::sharing::open_bundle(&key, &util::unb64(expect["bundle"].as_str().unwrap()).unwrap()).unwrap();
    assert_eq!(bundle["from"], "Py");
    let (_, _, _, k2) = shard::sharing::parse_link(expect["link"].as_str().unwrap()).unwrap();
    assert_eq!(k2, key);
    let own = shard::peer::crypto::own_psk(&lib.keyring().primary());
    assert_eq!(hex::encode(own), expect["own_psk"].as_str().unwrap());
    assert_eq!(hex::encode(shard::peer::crypto::link_psk(&key, &"a".repeat(32))), expect["link_psk"].as_str().unwrap());
    assert_eq!(shard::peer::crypto::open_signal(&own, expect["signal"].as_str().unwrap()).unwrap()["t"], "offer");

    // --- now Rust writes, Python reads -------------------------------------------------
    let src = root.join("rs-src");
    std::fs::create_dir_all(&src).unwrap();
    let mut data = vec![0u8; 3500];
    util::fill_random(&mut data);
    std::fs::write(src.join("from-rust.bin"), &data).unwrap();
    let folder = lib.create_folder("Rust folder", "").await.unwrap();
    let added = lib.add(&src.join("from-rust.bin"), "from-rust.bin", util::as_str(folder.get("id"))).await.unwrap();
    lib.rename(&added.id, "renamed by rust.bin").await.unwrap();
    lib.trash(&photo.id).await.unwrap();
    lib.restore(&photo.id).await.unwrap();
    lib.record("upload", "Rust wrote this", json!({}));
    lib.flush_activity_backup().await;
    let mut out_files = expect["files"].clone();
    out_files[&added.id] = json!({"name": "renamed by rust.bin", "sha256": added.sha256, "size": 3500});
    let mut listed: Vec<String> = lib.list().iter().map(|i| i.id.clone()).collect();
    listed.extend(lib.search(&shard::library::Search { trash: true, ..Default::default() }).unwrap().into_iter().map(|i| i.id));
    let indexed: Vec<String> = out_files.as_object().unwrap().keys().cloned().collect();
    let b_key = bytes_32(&key);
    let bundle_v = json!({"v": 2, "share_id": "b".repeat(32), "title": "t", "files": [{"name": "n", "path": "n", "uid": "b".repeat(32), "size": 0,
        "sha256": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855", "chunk_size": 1000, "chunks": [], "mime": "text/plain", "thumbnail": null}],
        "from": "Rs", "to": "", "created_at": 1.0, "expires_at": 4e9});
    let pub_key = shard::sharing::link_keys::parse_id(&shard::sharing::link_keys::my_id(&lib.keyring().primary(), "")).unwrap().0;
    let rs_expect = json!({
        "files": out_files, "listed": listed, "indexed": indexed, "recovery_key": expect["recovery_key"],
        "link_key": expect["link_key"],
        "password_fragment": shard::sharing::link_keys::lock_with_password(&b_key, "correct horse battery").unwrap(),
        "person_fragment": shard::sharing::link_keys::lock_for_person(&b_key, &pub_key),
        "bundle": util::b64(&shard::sharing::seal_bundle(&b_key, &bundle_v)),
        "own_psk": hex::encode(own),
        "signal": shard::peer::crypto::seal_signal(&own, &json!({"t": "answer", "v": 1, "cands": [["127.0.0.1", 9]]})),
    });
    std::fs::write(root.join("expect.json"), serde_json::to_string_pretty(&rs_expect).unwrap()).unwrap();
    let out = run_py(&["verify", &root.to_string_lossy()]);
    assert!(out.contains("python verify ok"), "{out}");
}

fn bytes_32(v: &[u8]) -> [u8; 32] {
    let mut k = [0u8; 32];
    k.copy_from_slice(v);
    k
}

/// A Python PC serves pieces to a Rust PC over the direct-transfer protocol.
#[tokio::test(flavor = "multi_thread")]
async fn python_peer_serves_rust_peer() {
    let Some((py, backend)) = python() else {
        eprintln!("skipped: no backend/.venv");
        return;
    };
    use std::io::BufRead;
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("compat").join("python_side.py");
    let mut child = Command::new(py)
        .arg(script)
        .arg("peer")
        .current_dir(&backend)
        .env("PYTHONPATH", &backend)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    std::io::BufReader::new(child.stdout.as_mut().unwrap()).read_line(&mut line).unwrap();
    let info: Value = serde_json::from_str(&line).unwrap();
    let r = tokio::task::spawn_blocking(move || {
        use shard::peer::protocol::PeerLink;
        use shard::peer::transport::PeerSocket;
        let node = PeerSocket::new("127.0.0.1", 0, None).unwrap();
        let psk = hex::decode(info["psk"].as_str().unwrap()).unwrap();
        let mut cid = [0u8; 8];
        cid.copy_from_slice(&hex::decode(info["conn"].as_str().unwrap()).unwrap());
        let addr = format!("127.0.0.1:{}", info["port"]).parse().unwrap();
        let conn = node.connect(cid, &psk, &[addr], Duration::from_secs(10)).expect("handshake with the Python PC");
        let link = PeerLink::new(conn, "python-pc".into(), "own".into());
        // the whole file in 100 kB pieces; the Python side checks each SHA-256
        let size = info["size"].as_u64().unwrap();
        let mut all = Vec::new();
        let mut off = 0;
        // we don't know the bytes, so ask for a piece with a wrong hash first: refused
        let refused = link.try_request(&json!({"file": "x"}), 0, 10, &"0".repeat(64)).unwrap().unwrap();
        assert!(refused.is_none());
        while off < size {
            let n = (size - off).min(100_000);
            // fetch blind by first learning the hash from the server is impossible, so the
            // Python side derives data from a fixed seed: recompute it here the same way
            let piece = python_bytes(off, n);
            let got = link.try_request(&json!({"file": "x"}), off, n, &util::sha256_hex(&piece)).unwrap().unwrap().expect("piece");
            assert_eq!(got, piece);
            all.extend(got);
            off += n;
        }
        assert_eq!(util::sha256_hex(&all), info["sha256"].as_str().unwrap());
        link.close();
        node.close();
    })
    .await;
    let _ = child.kill();
    r.unwrap();
}

/// `random.Random(3).randbytes(250_000)` from the Python side, read back
/// from a file the test writes once (Python's Mersenne Twister isn't worth
/// re-implementing here).
fn python_bytes(off: u64, n: u64) -> Vec<u8> {
    static DATA: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let data = DATA.get_or_init(|| {
        let (py, _) = python().unwrap();
        let out = Command::new(py).args(["-c", "import random,sys; sys.stdout.buffer.write(random.Random(3).randbytes(250_000))"]).output().unwrap();
        out.stdout
    });
    data[off as usize..(off + n) as usize].to_vec()
}
