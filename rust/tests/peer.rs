//! Direct PC-to-PC transfers: STUN, the UDP stream (with packet loss), and
//! two libraries finding each other through a fake Discord, with Discord
//! as the fallback (port of test_peer.py).

mod common;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use serde_json::{json, Value};
use shard::crypto::{Keyring, MasterKey};
use shard::engine::FileEngine;
use shard::library::Library;
use shard::manifest::ManifestStore;
use shard::peer::service::clean_candidates;
use shard::peer::transport::PeerSocket;
use shard::storage::local::LocalStorage;

async fn wait_until(mut cond: impl FnMut() -> bool, secs: f64) -> bool {
    let end = Instant::now() + Duration::from_secs_f64(secs);
    while Instant::now() < end {
        if cond() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

#[test]
fn candidates_from_the_network_are_checked() {
    let raw = json!([["10.0.0.2", 5000], ["not-an-ip", 1], ["10.0.0.2", 5000], ["1.2.3.4", 0], ["8.8.8.8", "53"], "x"]);
    let got: Vec<String> = clean_candidates(Some(&raw)).iter().map(|a| a.to_string()).collect();
    assert_eq!(got, ["10.0.0.2:5000", "8.8.8.8:53"]);
    assert!(clean_candidates(Some(&json!({"a": 1}))).is_empty());
    let m = MasterKey::generate();
    assert_eq!(shard::peer::crypto::own_psk(&m), shard::peer::crypto::own_psk(&MasterKey::new(m.raw()).unwrap()));
    let k = [7u8; 32];
    assert_ne!(shard::peer::crypto::link_psk(&k, &"a".repeat(32)), shard::peer::crypto::link_psk(&k, &"b".repeat(32)));
}

#[test]
fn stun_finds_the_public_address() {
    let server = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let mut buf = [0u8; 2048];
        let (_, addr) = server.recv_from(&mut buf).unwrap();
        let mut tx = [0u8; 12];
        tx.copy_from_slice(&buf[8..20]);
        server.send_to(&shard::peer::stun::success(&tx, "198.51.100.9:61000".parse().unwrap()), addr).unwrap();
    });
    let node = PeerSocket::new("127.0.0.1", 0, None).unwrap();
    let got = node.public_addresses(&[("127.0.0.1".into(), port)], Duration::from_secs(3));
    assert_eq!(got, vec!["198.51.100.9:61000".parse().unwrap()]);
    node.close();
}

fn stream_with_loss(loss: f64) {
    let lossy = |seed: u64| -> Option<shard::peer::transport::LossFn> {
        if loss == 0.0 {
            return None;
        }
        let state = std::sync::Mutex::new(seed);
        Some(Box::new(move |_d: &[u8], _a: SocketAddr| {
            let mut x = state.lock().unwrap();
            *x ^= *x << 13;
            *x ^= *x >> 7;
            *x ^= *x << 17;
            (*x % 10_000) as f64 / 10_000.0 < loss
        }))
    };
    let a = PeerSocket::new("127.0.0.1", 0, lossy(1)).unwrap();
    let b = PeerSocket::new("127.0.0.1", 0, lossy(2)).unwrap();
    let psk = shard::util::random_bytes::<32>();
    let cid = shard::util::random_bytes::<8>();
    let payload = Arc::new(data(1_500_000, 1));
    let p2 = payload.clone();
    b.expect(cid, &psk, Arc::new(move |c| c.send(&p2, Duration::from_secs(60)).unwrap()), Value::Null, Duration::from_secs(30));
    b.punch(cid, vec![format!("127.0.0.1:{}", a.port).parse().unwrap()], Duration::from_secs(5));
    // the first address is dead: the one that answers wins
    let conn = a.connect(cid, &psk, &["127.0.0.1:9".parse().unwrap(), format!("127.0.0.1:{}", b.port).parse().unwrap()], Duration::from_secs(5)).unwrap();
    assert_eq!(conn.recv_exact(payload.len(), Duration::from_secs(60)).unwrap(), *payload);
    a.close();
    b.close();
}

#[test]
fn stream_delivers_everything_in_order() {
    stream_with_loss(0.0);
}

#[test]
fn stream_survives_three_percent_packet_loss() {
    stream_with_loss(0.03);
}

#[test]
fn connect_fails_without_the_psk_and_unexpected_hellos_get_no_answer() {
    let a = PeerSocket::new("127.0.0.1", 0, None).unwrap();
    let b = PeerSocket::new("127.0.0.1", 0, None).unwrap();
    let cid = shard::util::random_bytes::<8>();
    b.expect(cid, &shard::util::random_bytes::<32>(), Arc::new(|_c| {}), Value::Null, Duration::from_secs(5));
    let addr: SocketAddr = format!("127.0.0.1:{}", b.port).parse().unwrap();
    assert!(a.connect(cid, &shard::util::random_bytes::<32>(), &[addr], Duration::from_secs(1)).is_err());
    assert!(a.connect(shard::util::random_bytes::<8>(), &shard::util::random_bytes::<32>(), &[addr], Duration::from_millis(800)).is_err());
    a.close();
    b.close();
}

// --- two libraries through a fake Discord ---------------------------------------------------

fn make_lib(f: &FakeDiscord, root: &std::path::Path, store_channel: &str, key: Option<&MasterKey>, bot: bool) -> Arc<Library> {
    let kr = Keyring::open(&root.join("keys")).unwrap();
    if let Some(k) = key {
        kr.add(k.clone()).unwrap();
        kr.set_primary(&k.key_id).unwrap();
    }
    let primary: shard::storage::DynStorage = if store_channel.is_empty() { Arc::new(LocalStorage::new(&root.join("storage"), CAP).unwrap()) } else { f.storage(store_channel) };
    let engine = FileEngine::new(primary, ManifestStore::open(&root.join("manifests")).unwrap(), CHUNK, &root.join("staging"), FAST, vec![Arc::new(LocalStorage::new(&root.join("storage"), CAP).unwrap())], Some(Arc::new(kr)), true).unwrap();
    let lib = Library::with_engine(root, f.net(), engine).unwrap();
    if bot {
        shard::config::UserConfig { storage_provider: "discord".into(), discord_bot_token: TOKEN.into(), discord_guild_id: GUILD_ID.into(), discord_channel_id: store_channel.into(), ..Default::default() }
            .save(&root.join("config.json"))
            .unwrap();
    }
    let p = &lib.peer;
    *p.host.lock().unwrap() = "127.0.0.1".into();
    p.stun_servers.lock().unwrap().clear();
    *p.answer_wait.lock().unwrap() = 5.0;
    *p.poll_answer_every.lock().unwrap() = 0.05;
    lib
}

struct Pcs {
    one: Arc<Library>,
    two: Arc<Library>,
}

fn pcs(f: &FakeDiscord, root: &std::path::Path) -> Pcs {
    let store = f.add_channel("shard-storage", Value::Null);
    let key = MasterKey::generate();
    Pcs { one: make_lib(f, &root.join("pc1"), &store, Some(&key), true), two: make_lib(f, &root.join("pc2"), &store, Some(&key), true) }
}

async fn add_file(lib: &Library, dir: &std::path::Path, size: usize, name: &str) -> (shard::library::FileInfo, Vec<u8>, std::path::PathBuf) {
    let b = data(size, size as u64);
    let p = write(dir, name, &b);
    (lib.add(&p, name, "").await.unwrap(), b, p)
}

fn serve_in_background(lib: &Arc<Library>) -> tokio::task::JoinHandle<()> {
    let l = lib.clone();
    tokio::spawn(async move {
        loop {
            let _ = l.peer.poll_once().await;
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn own_pcs_link_up_and_pieces_come_directly() {
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    let Pcs { one, two } = pcs(&f, d.path());
    let (info, bytes, src) = add_file(&one, d.path(), 7500, "video.mp4").await;
    one.peer.seeds.add(&info.id, &src); // PC 1 has the file on disk
    let m = one.store().load(&info.id).unwrap();
    two.store().save(&info.id, &m).unwrap(); // PC 2 learned of it from the file list backup
    let serving = serve_in_background(&one);
    let source = two.peer.own_source(&info.id, &m).expect("a source");
    assert!(source.fetch(&m.chunks[0]).await.is_none(), "first ask: starts finding a peer, Discord meanwhile");
    assert!(wait_until(|| two.peer.has_link("own"), 10.0).await, "{}", two.peer.last_error());
    assert_eq!(source.fetch(&m.chunks[1]).await.unwrap().to_vec(), bytes[1000..2000].to_vec());
    assert_eq!(source.peer_name(), one.peer.device_name);
    let out = d.path().join("out.mp4");
    two.restore_to(&info.id, &out, false).await.unwrap();
    assert_eq!(std::fs::read(&out).unwrap(), bytes);
    assert!(one.peer.stat("sent_bytes") >= 1000);
    // the note is gone from #shard-peers, and the channel is private
    let peer_ch = f.s().guild_channels.iter().find(|c| c["name"] == "shard-peers").cloned().unwrap();
    assert_eq!(f.messages(peer_ch["id"].as_str().unwrap()), 0);
    assert!(peer_ch["permission_overwrites"][0]["deny"].as_str().unwrap().parse::<u64>().unwrap() > 0);
    serving.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn download_job_reports_direct_bytes_and_seeds_the_copy() {
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    let Pcs { one, two } = pcs(&f, d.path());
    let (info, bytes, src) = add_file(&one, d.path(), 12_000, "video.mp4").await;
    one.peer.seeds.add(&info.id, &src);
    let m = one.store().load(&info.id).unwrap();
    two.store().save(&info.id, &m).unwrap();
    let serving = serve_in_background(&one);
    two.peer.own_source(&info.id, &m).unwrap().fetch(&m.chunks[0]).await;
    assert!(wait_until(|| two.peer.has_link("own"), 10.0).await, "{}", two.peer.last_error());
    two.transfers.start();
    let dest = d.path().join("dl").join("video.mp4");
    let job = two.transfers.download(&info.id, &dest).unwrap();
    let jid = job["id"].as_str().unwrap().to_string();
    assert!(wait_until(|| two.transfers.get(&jid).unwrap()["state"] == "done", 20.0).await);
    let done = two.transfers.get(&jid).unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), bytes);
    assert!(done["direct_bytes"].as_u64().unwrap() > 0 && done["direct_from"] == one.peer.device_name, "{done}");
    assert_eq!(two.peer.seeds.path_for(&info.id).unwrap(), dest, "PC 2 can now serve it too");
    serving.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn no_other_pc_means_a_plain_discord_download_and_changed_copies_are_not_served() {
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    let Pcs { one, two } = pcs(&f, d.path());
    let (info, bytes, src) = add_file(&one, d.path(), 7500, "video.mp4").await;
    let m = one.store().load(&info.id).unwrap();
    two.store().save(&info.id, &m).unwrap();
    *two.peer.answer_wait.lock().unwrap() = 0.3;
    let source = two.peer.own_source(&info.id, &m).unwrap();
    assert!(source.fetch(&m.chunks[0]).await.is_none());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(wait_until(|| !two.peer.connecting(), 5.0).await);
    assert!(two.peer.last_error().contains("answered") && !two.peer.has_link("own"));
    assert!(source.fetch(&m.chunks[0]).await.is_none(), "doesn't ask again right away");
    let out = d.path().join("out.bin");
    two.restore_to(&info.id, &out, false).await.unwrap();
    assert_eq!(std::fs::read(&out).unwrap(), bytes);

    one.peer.seeds.add(&info.id, &src);
    assert_eq!(one.peer.seeds.path_for(&info.id).unwrap(), src);
    std::fs::write(&src, vec![b'x'; bytes.len()]).unwrap(); // edited since: same size, new time
    shard::util::set_mtime(&src, shard::util::now() + 5.0).unwrap();
    assert!(one.peer.seeds.path_for(&info.id).is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn serving_scope_is_enforced_and_settings_are_saved() {
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    let Pcs { one, two } = pcs(&f, d.path());
    let (info, bytes, src) = add_file(&one, d.path(), 3000, "a.bin").await;
    one.peer.seeds.add(&info.id, &src);
    let c = one.store().load(&info.id).unwrap().chunks[0].clone();
    let req = json!({"want": {"file": info.id}, "offset": c.offset, "length": c.length, "sha256": c.sha256});
    let r = |v: &Value| v.as_object().unwrap().clone();
    assert_eq!(one.peer.read_piece_for(&json!(["own"]), &r(&req)).unwrap(), bytes[..1000].to_vec());
    assert!(one.peer.read_piece_for(&json!(["link", "a".repeat(32)]), &r(&req)).is_none(), "a link holder can't ask for other files");
    let mut bad = req.clone();
    bad["sha256"] = json!("0".repeat(64));
    assert!(one.peer.read_piece_for(&json!(["own"]), &r(&bad)).is_none());
    let mut big = req.clone();
    big["length"] = json!(1_000_000_000u64);
    assert!(one.peer.read_piece_for(&json!(["own"]), &r(&big)).is_none());

    let m = one.store().load(&info.id).unwrap();
    two.peer.configure(Some(false), None);
    assert!(two.peer.own_source(&info.id, &m).is_none());
    assert_eq!(one.peer.configure(None, Some(false))["links"], false);
    assert!(one.peer.own_enabled());
    let again = shard::peer::service::PeerService::new(std::sync::Weak::new(), &d.path().join("pc2"), f.net());
    assert!(!again.own_enabled(), "saved");
}

#[tokio::test(flavor = "multi_thread")]
async fn share_recipient_pulls_from_the_sharers_pc() {
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    let store = f.add_channel("shard-storage", Value::Null);
    let owner = make_lib(&f, &d.path().join("owner"), &store, None, true);
    let friend = make_lib(&f, &d.path().join("friend"), "", None, false); // the friend has no bot at all
    let (info, bytes, src) = add_file(&owner, d.path(), 6000, "video.mp4").await;
    owner.peer.seeds.add(&info.id, &src);
    let share = owner.sharing.create_many(&[info.id.clone()], &[], 30, Some("correct horse 1"), None, None).await.unwrap();
    let rec = owner.sharing.shares().values().next().cloned().unwrap();
    assert!(rec.get("key").is_none() && rec["peer_key"].is_string(), "only the derived peer key is kept");
    let got = friend.sharing.open_link(share["link"].as_str().unwrap(), Some("correct horse 1")).await.unwrap();
    let rid = got["id"].as_str().unwrap().to_string();
    let link = friend.sharing.received_map()[&rid]["link"].as_str().unwrap().to_string();
    let serving = serve_in_background(&owner);
    let source = friend.peer.link_source(&rid, 0, &link).unwrap();
    let reader = friend.sharing.reader(&rid, 0).await.unwrap();
    let m = reader.manifest.clone();
    assert!(source.fetch(&m.chunks[0]).await.is_none());
    let scope = format!("link:{rid}");
    assert!(wait_until(|| friend.peer.has_link(&scope), 10.0).await, "{}", friend.peer.last_error());
    assert_eq!(source.fetch(&m.chunks[2]).await.unwrap().to_vec(), bytes[2000..3000].to_vec());
    friend.transfers.start();
    let job = friend.sharing.save_to_library(&rid, "", 0, true).await.unwrap();
    assert_eq!(job["name"], "video.mp4");
    assert!(owner.peer.stat("sent_bytes") >= 2000);
    let ch = rec["channel_id"].as_str().unwrap();
    assert!(f.s().channels[ch].iter().all(|m| !m["content"].as_str().unwrap_or("").starts_with("shardp1:")), "the knock note was deleted");
    serving.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn peer_api() {
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    let s = pc(&f, &d.path().join("pc")).await;
    connect(&s).await;
    let (_, got) = s.json(s.get("/api/peer")).await;
    assert!(got["own"] == true && got["links"] == true && got["available"] == true && got["device_name"].as_str().is_some_and(|n| !n.is_empty()), "{got}");
    let (_, got) = s.json(s.req(reqwest::Method::PUT, "/api/peer").json(&json!({"links": false}))).await;
    assert!(got["own"] == true && got["links"] == false);
    assert!(s.state.library().unwrap().activity.entries().iter().any(|e| e["type"] == "peer_settings"));
}
