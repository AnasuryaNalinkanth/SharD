//! Direct transfers for one user's library. Seeds are files this PC has a
//! verified local copy of (synced folders, finished downloads). While a
//! download runs, the peer is asked first for each piece; the first time it
//! starts finding a peer in the background and returns None, so Discord
//! carries on meanwhile. Any error just drops the link: nothing about a
//! download depends on a peer. Serving: every 15 s one channel-list request,
//! then only channels whose last message changed are read.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::future::BoxFuture;
use serde_json::{json, Map, Value};

use super::crypto::{link_psk, open_signal, own_psk, seal_signal};
use super::protocol::{self, PeerLink};
use super::signaling::{answered_content, offer_content, split_content, wait_for_answer, BotSignals, HookRendezvous, OwnRendezvous, Rendezvous};
use super::transport::PeerSocket;
use crate::config::UserConfig;
use crate::engine::{DynSource, PieceSource};
use crate::error::{Error, Result};
use crate::library::Library;
use crate::manifest::{ChunkEntry, Manifest};
use crate::storage::discord::{id_string, Net};
use crate::storage::webhook::WebhookClient;
use crate::util;

pub const POLL_EVERY: f64 = 15.0;
pub const ANSWER_WAIT: f64 = 25.0;
pub const RETRY_AFTER: f64 = 300.0;
pub const OFFER_MAX_AGE: f64 = 90.0;
pub const LINK_IDLE: f64 = 60.0;
pub const NODE_IDLE: f64 = 120.0;
pub const MAX_SERVING: usize = 8;
pub const MAX_PIECE: u64 = 32 * 1024 * 1024;
pub const MAX_CANDIDATES: usize = 8;

/// This PC's LAN addresses (no loopback, no link-local).
pub fn local_ipv4s() -> Vec<String> {
    let mut ips = Vec::new();
    // the interface with the default route (sends nothing)
    if let Ok(s) = UdpSocket::bind("0.0.0.0:0") {
        if s.connect("8.8.8.8:80").is_ok() {
            if let Ok(SocketAddr::V4(a)) = s.local_addr() {
                ips.push(a.ip().to_string());
            }
        }
    }
    // (macOS has only Bonjour names, and looking one up can stall for seconds;
    // a phone's is just its model, nothing to look up)
    #[cfg(not(any(target_os = "macos", target_os = "android", target_os = "ios")))]
    if let Ok(host) = hostname() {
        if let Ok(addrs) = std::net::ToSocketAddrs::to_socket_addrs(&(host.as_str(), 0)) {
            for a in addrs {
                if let SocketAddr::V4(v4) = a {
                    ips.push(v4.ip().to_string());
                }
            }
        }
    }
    let mut out: Vec<String> = Vec::new();
    for ip in ips {
        if ip.starts_with("127.") || ip.starts_with("169.254.") || ip.starts_with("0.") || out.contains(&ip) {
            continue;
        }
        out.push(ip);
    }
    out
}

pub fn hostname() -> std::io::Result<String> {
    if let Ok(n) = std::env::var("COMPUTERNAME") {
        if !n.is_empty() {
            return Ok(n);
        }
    }
    #[cfg(target_os = "macos")]
    {
        let mut buf = [0u8; 256];
        if unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len() - 1) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let name: Vec<u8> = buf.into_iter().take_while(|b| *b != 0).collect();
        let name = String::from_utf8_lossy(&name).trim_end_matches(".local").to_string();
        if name.is_empty() { Err(std::io::Error::other("no host name")) } else { Ok(name) }
    }
    #[cfg(not(target_os = "macos"))]
    std::env::var("HOSTNAME").map_err(std::io::Error::other)
}

/// Addresses from a signal, checked: IPv4, a real port, at most a few.
pub fn clean_candidates(raw: Option<&Value>) -> Vec<SocketAddr> {
    let mut out = Vec::new();
    let Some(list) = raw.and_then(|r| r.as_array()) else { return out };
    for c in list.iter().take(MAX_CANDIDATES) {
        let ip = c.get(0).and_then(|i| i.as_str()).and_then(|i| i.parse::<Ipv4Addr>().ok());
        let port = c.get(1).and_then(|p| p.as_i64().or_else(|| p.as_str().and_then(|s| s.parse().ok())));
        if let (Some(ip), Some(port)) = (ip, port) {
            if (1..65536).contains(&port) {
                let a = SocketAddr::V4(SocketAddrV4::new(ip, port as u16));
                if !out.contains(&a) {
                    out.push(a);
                }
            }
        }
    }
    out
}

/// Local copies this PC can serve pieces from.
pub struct Seeds {
    pub path: PathBuf,
    library: Weak<Library>,
    lock: Mutex<()>,
    sync_cache: Mutex<(Option<Instant>, HashMap<String, (PathBuf, u64, i128)>)>,
}

impl Seeds {
    pub fn add(&self, file_id: &str, local: &Path) {
        let Ok(meta) = fs::metadata(local) else { return };
        let _g = self.lock.lock().unwrap();
        let mut data = util::read_json_object(&self.path);
        data.insert(file_id.into(), json!({"path": local.to_string_lossy(), "size": meta.len(), "mtime_ns": util::mtime_ns(&meta) as i64}));
        if data.len() > 20_000 {
            let keep: Vec<(String, Value)> = data.iter().skip(data.len() - 10_000).map(|(k, v)| (k.clone(), v.clone())).collect();
            data = keep.into_iter().collect();
        }
        let _ = util::write_json(&self.path, &Value::Object(data));
    }

    fn synced(&self) -> HashMap<String, (PathBuf, u64, i128)> {
        let mut c = self.sync_cache.lock().unwrap();
        if c.0.is_some_and(|t| t.elapsed() < Duration::from_secs(30)) {
            return c.1.clone();
        }
        let m = self.library.upgrade().map(|l| l.sync.local_copies()).unwrap_or_default();
        *c = (Some(Instant::now()), m.clone());
        m
    }

    /// A local copy of `file_id` that is still as it was, or None.
    pub fn path_for(&self, file_id: &str) -> Option<PathBuf> {
        let lib = self.library.upgrade()?;
        let size = lib.store().load(file_id).ok()?.size_bytes;
        let mut cands = Vec::new();
        if let Some(r) = util::read_json_object(&self.path).get(file_id) {
            cands.push((PathBuf::from(util::as_str(r.get("path"))), r.get("size").and_then(|s| s.as_u64()).unwrap_or(u64::MAX), r.get("mtime_ns").and_then(|m| m.as_i64()).map(|m| m as i128).unwrap_or(-1)));
        }
        if let Some(s) = self.synced().get(file_id) {
            cands.push(s.clone());
        }
        for (p, want_size, mtime) in cands {
            if let Ok(meta) = fs::metadata(&p) {
                if meta.len() == size && size == want_size && util::mtime_ns(&meta) == mtime {
                    return Some(p);
                }
            }
        }
        None
    }
}

type Connector = Arc<dyn Fn(Value, String) -> BoxFuture<'static, Result<Arc<PeerLink>>> + Send + Sync>;

/// Asked for each piece of one download; None means "use Discord".
pub struct PeerSource {
    service: Weak<PeerService>,
    scope: String,
    want: Value,
    want_key: String,
    connector: Connector,
    bytes: std::sync::atomic::AtomicU64,
    name: Mutex<String>,
}

impl PieceSource for PeerSource {
    fn fetch<'a>(&'a self, chunk: &'a ChunkEntry) -> BoxFuture<'a, Option<Bytes>> {
        Box::pin(async move {
            let service = self.service.upgrade()?;
            let link = service.link_for(&self.scope, &self.want_key, &self.want, self.connector.clone())?;
            if link.missing.lock().unwrap().contains(&self.want_key) {
                return None;
            }
            let (l2, want, c) = (link.clone(), self.want.clone(), chunk.clone());
            let r = tokio::task::spawn_blocking(move || l2.try_request(&want, c.offset, c.length, &c.sha256)).await.ok()??;
            let data = match r {
                Ok(d) => d,
                Err(e) => {
                    crate::log_info!("Direct transfer from {} stopped: {e}", if link.name.is_empty() { "peer" } else { &link.name });
                    service.drop_link(&link);
                    return None;
                }
            };
            *link.last_used.lock().unwrap() = Instant::now();
            let Some(data) = data else {
                link.missing.lock().unwrap().insert(self.want_key.clone());
                return None;
            };
            if data.len() as u64 != chunk.length || util::sha256_hex(&data) != chunk.sha256 {
                crate::log_warn!("A piece from {} didn't match; using Discord", link.name);
                service.drop_link(&link);
                return None;
            }
            self.bytes.fetch_add(data.len() as u64, Ordering::SeqCst);
            *self.name.lock().unwrap() = link.name.clone();
            service.count("in", data.len() as u64, &link.name);
            Some(Bytes::from(data))
        })
    }

    fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::SeqCst)
    }

    fn peer_name(&self) -> String {
        self.name.lock().unwrap().clone()
    }
}

struct Inner {
    node: Option<Arc<PeerSocket>>,
    node_public: (Option<Instant>, Vec<SocketAddrV4>),
    links: HashMap<String, Arc<PeerLink>>,
    connecting: HashSet<String>,
    failed: HashMap<(String, String), Instant>,
    handled: VecDeque<String>,
    seen: HashMap<String, u64>,
    bot: Option<((String, String), Arc<BotSignals>)>,
    stats: Map<String, Value>,
    last_error: String,
}

pub struct PeerService {
    library: Weak<Library>,
    pub root: PathBuf,
    pub path: PathBuf,
    pub seeds: Seeds,
    net: Net,
    pub host: Mutex<String>,
    pub stun_servers: Mutex<Vec<(String, u16)>>,
    pub poll_every: Mutex<f64>,
    pub answer_wait: Mutex<f64>,
    pub poll_answer_every: Mutex<f64>,
    pub device_name: String,
    data: Mutex<Map<String, Value>>,
    inner: Mutex<Inner>,
    stop: Arc<AtomicBool>,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    me: Weak<PeerService>,
    /// Does YouTube imports for this person's phones (not set on a phone).
    pub importer: Mutex<Option<Weak<crate::media::ytdlp::Importer>>>,
    pub errand_pace: Mutex<super::errand::Pace>,
}

impl PeerService {
    pub fn new(library: Weak<Library>, root: &Path, net: Net) -> PeerService {
        let path = root.join("peer.json");
        let mut data = util::read_json_object(&path);
        if !data.get("device_id").and_then(|d| d.as_str()).is_some_and(|d| d.len() == 32) {
            data = Map::new();
            data.insert("device_id".into(), json!(hex::encode(util::random_bytes::<16>())));
            data.insert("own".into(), json!(true));
            data.insert("links".into(), json!(true));
            let _ = util::write_json(&path, &Value::Object(data.clone()));
        }
        let mut stats = Map::new();
        stats.insert("received_bytes".into(), json!(0));
        stats.insert("sent_bytes".into(), json!(0));
        stats.insert("last_peer".into(), json!(""));
        stats.insert("last_at".into(), Value::Null);
        PeerService {
            seeds: Seeds { path: root.join("peer_seeds.json"), library: library.clone(), lock: Mutex::new(()), sync_cache: Mutex::new((None, HashMap::new())) },
            library,
            root: root.to_path_buf(),
            path,
            net,
            host: Mutex::new("0.0.0.0".into()),
            stun_servers: Mutex::new(super::stun::DEFAULT_SERVERS.iter().map(|(h, p)| (h.to_string(), *p)).collect()),
            poll_every: Mutex::new(POLL_EVERY),
            answer_wait: Mutex::new(ANSWER_WAIT),
            poll_answer_every: Mutex::new(1.5),
            device_name: hostname().unwrap_or_else(|_| util::PC.into()).chars().take(60).collect(),
            data: Mutex::new(data),
            inner: Mutex::new(Inner {
                node: None,
                node_public: (None, vec![]),
                links: HashMap::new(),
                connecting: HashSet::new(),
                failed: HashMap::new(),
                handled: VecDeque::new(),
                seen: HashMap::new(),
                bot: None,
                stats,
                last_error: String::new(),
            }),
            stop: Arc::new(AtomicBool::new(false)),
            task: Mutex::new(None),
            me: Weak::new(),
            importer: Mutex::new(None),
            errand_pace: Default::default(),
        }
    }

    fn me(&self) -> Option<Arc<PeerService>> {
        if let Some(m) = self.me.upgrade() {
            return Some(m);
        }
        self.library.upgrade().map(|l| l.peer.clone())
    }

    pub fn device_id(&self) -> String {
        util::as_str(self.data.lock().unwrap().get("device_id")).to_string()
    }

    pub fn own_enabled(&self) -> bool {
        self.data.lock().unwrap().get("own").and_then(|v| v.as_bool()).unwrap_or(true)
    }

    pub fn links_enabled(&self) -> bool {
        self.data.lock().unwrap().get("links").and_then(|v| v.as_bool()).unwrap_or(true)
    }

    pub fn configure(&self, own: Option<bool>, links: Option<bool>) -> Value {
        {
            let mut d = self.data.lock().unwrap();
            if let Some(o) = own {
                d.insert("own".into(), json!(o));
            }
            if let Some(l) = links {
                d.insert("links".into(), json!(l));
            }
            let _ = util::write_json(&self.path, &Value::Object(d.clone()));
        }
        if !self.own_enabled() && !self.links_enabled() {
            self.close_all();
        }
        self.status()
    }

    pub fn status(&self) -> Value {
        let available = self.bot().is_some();
        let inner = self.inner.lock().unwrap();
        let active: Vec<Value> = inner
            .links
            .values()
            .filter(|l| l.alive())
            .map(|l| json!({"name": l.name, "kind": l.scope.split(':').next().unwrap_or(""), "bytes": l.bytes.load(Ordering::SeqCst), "pieces": l.pieces.load(Ordering::SeqCst)}))
            .collect();
        let mut out = json!({"own": self.own_enabled(), "links": self.links_enabled(), "device_name": self.device_name, "available": available, "active": active, "last_error": inner.last_error});
        for (k, v) in &inner.stats {
            out[k] = v.clone();
        }
        out
    }

    pub fn has_link(&self, scope: &str) -> bool {
        self.inner.lock().unwrap().links.get(scope).is_some_and(|l| l.alive())
    }

    pub fn link(&self, scope: &str) -> Option<Arc<PeerLink>> {
        self.inner.lock().unwrap().links.get(scope).cloned()
    }

    pub fn connecting(&self) -> bool {
        !self.inner.lock().unwrap().connecting.is_empty()
    }

    pub fn last_error(&self) -> String {
        self.inner.lock().unwrap().last_error.clone()
    }

    pub fn stat(&self, k: &str) -> u64 {
        self.inner.lock().unwrap().stats.get(k).and_then(|v| v.as_u64()).unwrap_or(0)
    }

    /// Serve one piece request as the protocol would (tests check the scope rules).
    pub fn read_piece_for(&self, ctx: &Value, req: &Map<String, Value>) -> Option<Vec<u8>> {
        self.read_piece(ctx, req)
    }

    fn count(&self, dir: &str, n: u64, peer: &str) {
        let mut inner = self.inner.lock().unwrap();
        let k = if dir == "in" { "received_bytes" } else { "sent_bytes" };
        let cur = inner.stats.get(k).and_then(|v| v.as_u64()).unwrap_or(0);
        inner.stats.insert(k.into(), json!(cur + n));
        if !peer.is_empty() {
            inner.stats.insert("last_peer".into(), json!(peer));
        }
        inner.stats.insert("last_at".into(), json!(util::now()));
    }

    pub(crate) fn bot(&self) -> Option<Arc<BotSignals>> {
        let cfg = UserConfig::load(&self.root.join("config.json"));
        if !cfg.has_bot() {
            return None;
        }
        let key = (cfg.discord_bot_token.clone(), cfg.discord_guild_id.clone());
        let mut inner = self.inner.lock().unwrap();
        if let Some((k, b)) = &inner.bot {
            if *k == key {
                return Some(b.clone());
            }
        }
        let bot = Arc::new(BotSignals::new(&self.net, &cfg.discord_bot_token, &cfg.discord_guild_id).ok()?);
        inner.bot = Some((key, bot.clone()));
        Some(bot)
    }

    // --- the UDP socket -------------------------------------------------------------

    fn ensure_node(&self) -> Result<Arc<PeerSocket>> {
        let mut inner = self.inner.lock().unwrap();
        if let Some(n) = &inner.node {
            if !n.is_closed() {
                return Ok(n.clone());
            }
        }
        let host = self.host.lock().unwrap().clone();
        let n = PeerSocket::new(&host, 0, None)?;
        inner.node = Some(n.clone());
        inner.node_public = (None, vec![]);
        Ok(n)
    }

    fn candidates(&self, node: &Arc<PeerSocket>) -> Vec<Value> {
        let host = self.host.lock().unwrap().clone();
        let ips = if host != "0.0.0.0" && !host.is_empty() { vec![host] } else { local_ipv4s() };
        let mut out: Vec<Value> = ips.into_iter().map(|ip| json!([ip, node.port])).collect();
        let (at, cached) = self.inner.lock().unwrap().node_public.clone();
        let public = if at.is_some_and(|t| t.elapsed() < Duration::from_secs(60)) {
            cached
        } else {
            let servers = self.stun_servers.lock().unwrap().clone();
            let p = if servers.is_empty() { vec![] } else { node.public_addresses(&servers, Duration::from_secs(2)) };
            self.inner.lock().unwrap().node_public = (Some(Instant::now()), p.clone());
            p
        };
        for a in public {
            let v = json!([a.ip().to_string(), a.port()]);
            if !out.contains(&v) {
                out.push(v);
            }
        }
        out.truncate(MAX_CANDIDATES);
        out
    }

    /// Close links nobody used for a while, and the socket once idle.
    pub fn reap(&self) {
        let (links, node) = {
            let mut inner = self.inner.lock().unwrap();
            let stale: Vec<String> = inner.links.iter().filter(|(_, l)| !l.alive() || l.last_used.lock().unwrap().elapsed().as_secs_f64() > LINK_IDLE).map(|(k, _)| k.clone()).collect();
            let links: Vec<Arc<PeerLink>> = stale.iter().filter_map(|k| inner.links.remove(k)).collect();
            let idle = inner.node.as_ref().is_some_and(|n| inner.links.is_empty() && inner.connecting.is_empty() && !n.busy() && n.last_used.lock().unwrap().elapsed().as_secs_f64() > NODE_IDLE);
            (links, if idle { inner.node.take() } else { None })
        };
        for l in links {
            l.close();
        }
        if let Some(n) = node {
            n.close();
        }
    }

    fn close_all(&self) {
        let (links, node) = {
            let mut inner = self.inner.lock().unwrap();
            (inner.links.drain().map(|(_, l)| l).collect::<Vec<_>>(), inner.node.take())
        };
        for l in links {
            l.close();
        }
        if let Some(n) = node {
            n.close();
        }
    }

    // --- downloading side --------------------------------------------------------------

    /// For a download of one of this user's files stored on Discord.
    pub fn own_source(&self, file_id: &str, manifest: &Manifest) -> Option<DynSource> {
        if !self.own_enabled() || manifest.provider != "discord" || self.bot().is_none() {
            return None;
        }
        let weak = self.me()?;
        let connector: Connector = {
            let w = Arc::downgrade(&weak);
            Arc::new(move |want: Value, scope: String| {
                let w = w.clone();
                Box::pin(async move {
                    let s = w.upgrade().ok_or(Error::Stopping)?;
                    let bot = s.bot().ok_or_else(|| Error::Storage("Discord isn't connected".into()))?;
                    let channel = bot.peer_channel(true, None).await?.ok_or_else(|| Error::Storage("no #shard-peers".into()))?;
                    let lib = s.library.upgrade().ok_or(Error::Stopping)?;
                    let psk = own_psk(&lib.keyring().primary());
                    s.connect(Box::new(OwnRendezvous { bot, channel }), &psk, want, scope).await
                })
            })
        };
        Some(Arc::new(self.source(&weak, "own".into(), json!({"file": file_id}), connector)))
    }

    fn source(&self, me: &Arc<PeerService>, scope: String, want: Value, connector: Connector) -> PeerSource {
        PeerSource {
            service: Arc::downgrade(me),
            scope,
            want_key: canonical(&want),
            want,
            connector,
            bytes: Default::default(),
            name: Mutex::new(String::new()),
        }
    }

    /// For a file from a share link someone sent this user.
    pub fn link_source(&self, rid: &str, index: usize, link: &str) -> Option<DynSource> {
        if !self.links_enabled() {
            return None;
        }
        let (hook_id, token, _, key) = crate::sharing::parse_link(link).ok()?;
        let psk = link_psk(&key, rid);
        let me = self.me()?;
        let w = Arc::downgrade(&me);
        let net = self.net.clone();
        let connector: Connector = Arc::new(move |want: Value, scope: String| {
            let (w, net, hook_id, token) = (w.clone(), net.clone(), hook_id.clone(), token.clone());
            Box::pin(async move {
                let s = w.upgrade().ok_or(Error::Stopping)?;
                let hook = WebhookClient::new(&net, &hook_id, &token)?;
                s.connect(Box::new(HookRendezvous(hook)), &psk, want, scope).await
            })
        });
        Some(Arc::new(self.source(&me, format!("link:{rid}"), json!({"share": rid, "index": index}), connector)))
    }

    /// A live link for `scope`, or None (and maybe start finding one).
    fn link_for(&self, scope: &str, want_key: &str, want: &Value, connector: Connector) -> Option<Arc<PeerLink>> {
        {
            let mut inner = self.inner.lock().unwrap();
            if let Some(l) = inner.links.get(scope) {
                if l.alive() {
                    return Some(l.clone());
                }
            }
            inner.links.remove(scope);
            let fk = (scope.to_string(), want_key.to_string());
            if inner.connecting.contains(scope) || inner.failed.get(&fk).is_some_and(|t| t.elapsed().as_secs_f64() < RETRY_AFTER) || self.stop.load(Ordering::SeqCst) {
                return None;
            }
            inner.connecting.insert(scope.to_string());
        }
        let me = self.me()?;
        let (scope, fk, want) = (scope.to_string(), (scope.to_string(), want_key.to_string()), want.clone());
        tokio::spawn(async move {
            let r = connector(want, scope.clone()).await;
            let mut inner = me.inner.lock().unwrap();
            match r {
                Ok(link) => {
                    *link.last_used.lock().unwrap() = Instant::now();
                    crate::log_info!("Direct transfer link up with {}", if link.name.is_empty() { "peer" } else { &link.name });
                    inner.links.insert(scope.clone(), link);
                    inner.failed.remove(&fk);
                }
                Err(e) => {
                    inner.failed.insert(fk, Instant::now());
                    inner.last_error = e.to_string();
                    crate::log_info!("No direct transfer: {e}");
                }
            }
            inner.connecting.remove(&scope);
        });
        None
    }

    fn drop_link(&self, link: &Arc<PeerLink>) {
        let mut inner = self.inner.lock().unwrap();
        if inner.links.get(&link.scope).is_some_and(|l| Arc::ptr_eq(l, link)) {
            inner.links.remove(&link.scope);
        }
        drop(inner);
        link.conn.close();
    }

    async fn connect(&self, rv: Box<dyn Rendezvous>, psk: &[u8], want: Value, scope: String) -> Result<Arc<PeerLink>> {
        let node = self.ensure_node()?;
        let conn_id = util::random_bytes::<8>();
        let n2 = node.clone();
        let me = self.me().ok_or(Error::Stopping)?;
        let cands = tokio::task::spawn_blocking(move || me.candidates(&n2)).await.map_err(|e| Error::Storage(e.to_string()))?;
        let offer = json!({"t": "offer", "v": 1, "dev": self.device_id(), "name": self.device_name, "conn": hex::encode(conn_id),
                           "cands": cands, "want": want, "ts": util::now()});
        let mid = rv.post(&offer_content(&seal_signal(psk, &offer))).await?;
        let stop = self.stop.clone();
        let wait = Duration::from_secs_f64(*self.answer_wait.lock().unwrap());
        let every = Duration::from_secs_f64(*self.poll_answer_every.lock().unwrap());
        let r: Result<Arc<PeerLink>> = async {
            let sealed = wait_for_answer(rv.as_ref(), &mid, wait, every, &move || stop.load(Ordering::SeqCst))
                .await
                .ok_or_else(|| Error::Storage("None of your other PCs answered (off, or don't have this file)".into()))?;
            let answer = open_signal(psk, &sealed).map_err(|_| Error::Storage("The answer wasn't sealed with the right key".into()))?;
            let cands = clean_candidates(answer.get("cands"));
            let psk2 = psk.to_vec();
            let conn = tokio::task::spawn_blocking(move || node.connect(conn_id, &psk2, &cands, Duration::from_secs(10)))
                .await
                .map_err(|e| Error::Storage(e.to_string()))?
                .map_err(|e| Error::Storage(e.0))?;
            let name: String = util::as_str(answer.get("name")).chars().take(60).collect();
            Ok(Arc::new(PeerLink::new(conn, name, scope)))
        }
        .await;
        if let Err(e) = rv.remove(&mid).await {
            crate::log_info!("Could not delete a direct-transfer note: {e}");
        }
        r
    }

    // --- serving side ---------------------------------------------------------------------

    pub fn start(self: &Arc<Self>) {
        let mut t = self.task.lock().unwrap();
        if t.is_some() {
            return;
        }
        self.stop.store(false, Ordering::SeqCst);
        let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
        let w = Arc::downgrade(self);
        let stop = self.stop.clone();
        *t = Some(rt.spawn(async move {
            loop {
                let every = match w.upgrade() {
                    Some(s) => *s.poll_every.lock().unwrap(),
                    None => return,
                };
                tokio::time::sleep(Duration::from_secs_f64(every)).await;
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                let Some(s) = w.upgrade() else { return };
                if let Err(e) = s.poll_once().await {
                    crate::log_info!("Direct transfer check failed: {e}");
                }
                s.reap();
            }
        }));
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.task.lock().unwrap().take() {
            t.abort();
        }
        self.close_all();
    }

    fn own_psks(&self) -> Vec<[u8; 32]> {
        self.library.upgrade().map(|l| l.keyring().all().iter().map(|k| own_psk(k)).collect()).unwrap_or_default()
    }

    fn share_psk(sid: &str, rec: &Value) -> Option<Vec<u8>> {
        if let Some(k) = rec.get("peer_key").and_then(|k| k.as_str()) {
            return util::unb64(k).ok();
        }
        if let Some(k) = rec.get("key").and_then(|k| k.as_str()) {
            return util::unb64(k).ok().map(|k| link_psk(&k, sid).to_vec());
        }
        None
    }

    /// Answer new offers this PC can serve. Returns how many it answered.
    pub async fn poll_once(&self) -> Result<usize> {
        if !(self.own_enabled() || self.links_enabled()) {
            return Ok(0);
        }
        let Some(bot) = self.bot() else { return Ok(0) };
        let chans = bot.channels().await?;
        let by_id: HashMap<String, Value> = chans.iter().map(|c| (id_string(c.get("id")), c.clone())).collect();
        let mut boards: Vec<(String, Vec<Vec<u8>>, Value, Option<Value>)> = Vec::new();
        if self.own_enabled() {
            if let Some(ch) = bot.peer_channel(false, Some(&chans)).await? {
                if by_id.contains_key(&ch) {
                    boards.push((ch, self.own_psks().into_iter().map(|p| p.to_vec()).collect(), json!(["own"]), None));
                }
            }
        }
        if self.links_enabled() {
            if let Some(lib) = self.library.upgrade() {
                for (sid, rec) in lib.sharing.shares() {
                    if sid.starts_with('_') || !rec.is_object() {
                        continue;
                    }
                    let ch = id_string(rec.get("channel_id"));
                    if let Some(psk) = Self::share_psk(&sid, &rec) {
                        if by_id.contains_key(&ch) && util::as_f64(rec.get("expires_at")).unwrap_or(0.0) > util::now() {
                            boards.push((ch, vec![psk], json!(["link", sid]), Some(rec)));
                        }
                    }
                }
            }
        }
        let mut answered = 0;
        for (ch, psks, ctx, rec) in boards {
            let last: u64 = id_string(by_id[&ch].get("last_message_id")).parse().unwrap_or(0);
            let after = self.inner.lock().unwrap().seen.get(&ch).copied();
            if after.is_some_and(|a| last <= a) {
                continue;
            }
            let msgs = bot.messages_after(&ch, after, if after.is_some() { 50 } else { 20 }).await?;
            let top = msgs.iter().map(|m| id_string(m.get("id")).parse::<u64>().unwrap_or(0)).max().unwrap_or(0).max(after.unwrap_or(0)).max(last);
            self.inner.lock().unwrap().seen.insert(ch.clone(), top);
            for m in msgs {
                match self.consider(&bot, &ch, &m, &psks, &ctx, rec.as_ref()).await {
                    Ok(n) => answered += n,
                    Err(e) => crate::log_info!("Could not answer a direct-transfer offer: {e}"),
                }
            }
        }
        Ok(answered)
    }

    async fn consider(&self, bot: &BotSignals, channel: &str, msg: &Value, psks: &[Vec<u8>], ctx: &Value, rec: Option<&Value>) -> Result<usize> {
        let content = util::as_str(msg.get("content"));
        let mid = id_string(msg.get("id"));
        let Some((offer_s, answer)) = split_content(content) else { return Ok(0) };
        if answer.is_some() || self.inner.lock().unwrap().handled.contains(&mid) {
            return Ok(0);
        }
        let Some((psk, offer)) = psks.iter().find_map(|p| open_signal(p, &offer_s).ok().map(|o| (p.clone(), o))) else { return Ok(0) };
        {
            let mut inner = self.inner.lock().unwrap();
            inner.handled.push_back(mid.clone());
            if inner.handled.len() > 500 {
                inner.handled.pop_front();
            }
        }
        if super::errand::is_request(&offer) && ctx.get(0).and_then(|c| c.as_str()) == Some("own") && util::as_str(offer.get("dev")) != self.device_id() {
            let importer = self.importer.lock().unwrap().as_ref().and_then(|i| i.upgrade());
            let (Some(importer), Some(bot)) = (importer, self.bot()) else { return Ok(0) };
            let (library, pace) = (self.library.clone(), *self.errand_pace.lock().unwrap());
            let (channel, device, name) = (channel.to_string(), self.device_id(), self.device_name.clone());
            tokio::spawn(async move {
                if let Err(e) = super::errand::serve(importer, library, bot, channel, mid, offer_s, psk, offer, device, name, pace).await {
                    crate::log_info!("An import for a phone stopped: {e}");
                }
            });
            return Ok(1);
        }
        if util::as_str(offer.get("t")) != "offer" || util::as_str(offer.get("dev")) == self.device_id() {
            return Ok(0);
        }
        let Some(ts) = util::as_f64(offer.get("ts")) else { return Ok(0) };
        if (util::now() - ts).abs() > OFFER_MAX_AGE {
            return Ok(0);
        }
        let Ok(cid) = hex::decode(util::as_str(offer.get("conn"))) else { return Ok(0) };
        if cid.len() != 8 || self.file_for(ctx, offer.get("want")).is_none() {
            return Ok(0);
        }
        let node = self.ensure_node()?;
        if node.conn_count() >= MAX_SERVING {
            return Ok(0);
        }
        let mut conn_id = [0u8; 8];
        conn_id.copy_from_slice(&cid);
        let me = self.me().ok_or(Error::Stopping)?;
        let w = Arc::downgrade(&me);
        node.expect(
            conn_id,
            &psk,
            Arc::new(move |conn| {
                if let Some(s) = w.upgrade() {
                    let name = s.device_name.clone();
                    let s2 = s.clone();
                    protocol::serve(conn, &move |ctx, req| s2.read_piece(ctx, req), &name);
                }
            }),
            ctx.clone(),
            Duration::from_secs(30),
        );
        let n2 = node.clone();
        let cands = tokio::task::spawn_blocking(move || me.candidates(&n2)).await.map_err(|e| Error::Storage(e.to_string()))?;
        let answer = json!({"t": "answer", "v": 1, "dev": self.device_id(), "name": self.device_name, "cands": cands, "ts": util::now()});
        let content = answered_content(content, &seal_signal(&psk, &answer))?;
        if ctx.get(0).and_then(|c| c.as_str()) == Some("own") {
            bot.edit(channel, &mid, &content).await?;
        } else if let Some(rec) = rec {
            let hook = WebhookClient::new(&self.net, util::as_str(rec.get("webhook_id")), util::as_str(rec.get("webhook_token")))?;
            hook.edit_text(&mid, &content).await?;
        }
        node.punch(conn_id, clean_candidates(offer.get("cands")), Duration::from_secs(12));
        Ok(1)
    }

    /// The file id `want` names, if this connection may ask for it.
    fn file_for(&self, ctx: &Value, want: Option<&Value>) -> Option<String> {
        let want = want?.as_object()?;
        let fid = match ctx.get(0).and_then(|c| c.as_str())? {
            "own" => want.get("file")?.as_str()?.to_string(),
            "link" => {
                let sid = ctx.get(1)?.as_str()?;
                if want.get("share")?.as_str()? != sid {
                    return None;
                }
                let lib = self.library.upgrade()?;
                let rec = lib.sharing.shares().get(sid).cloned()?;
                let idx = want.get("index")?.as_i64()?;
                if idx < 0 {
                    return None;
                }
                let ids: Vec<String> = match rec.get("file_ids").and_then(|f| f.as_array()) {
                    Some(a) => a.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
                    None => vec![util::as_str(rec.get("file_id")).to_string()],
                };
                ids.get(idx as usize)?.clone()
            }
            _ => return None,
        };
        self.seeds.path_for(&fid).map(|_| fid)
    }

    fn read_piece(&self, ctx: &Value, req: &Map<String, Value>) -> Option<Vec<u8>> {
        let fid = self.file_for(ctx, req.get("want"))?;
        let offset = req.get("offset")?.as_i64()?;
        let length = req.get("length")?.as_u64()?;
        let sha = req.get("sha256")?.as_str()?;
        if offset < 0 || length == 0 || length > MAX_PIECE {
            return None;
        }
        let path = self.seeds.path_for(&fid)?;
        let mut f = fs::File::open(path).ok()?;
        f.seek(SeekFrom::Start(offset as u64)).ok()?;
        let mut data = vec![0u8; length as usize];
        let mut n = 0;
        while n < data.len() {
            match f.read(&mut data[n..]) {
                Ok(0) => break,
                Ok(k) => n += k,
                Err(_) => return None,
            }
        }
        if n as u64 != length || util::sha256_hex(&data) != sha {
            return None;
        }
        self.count("out", length, "");
        Some(data)
    }
}

/// `json.dumps(want, sort_keys=True)` (an internal key only).
fn canonical(v: &Value) -> String {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            format!("{{{}}}", keys.iter().map(|k| format!("{:?}: {}", k, canonical(&m[*k]))).collect::<Vec<_>>().join(", "))
        }
        other => other.to_string(),
    }
}
