//! Test helpers: a fake Discord (API, CDN, webhooks, OAuth) on a local port,
//! small libraries on local storage, and the HTTP API on a free port.
#![allow(dead_code)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::{Path as P, Query, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::Router;
use serde_json::{json, Value};

use shard::crypto::Keyring;
use shard::engine::{FileEngine, RetryPolicy};
use shard::library::Library;
use shard::manifest::ManifestStore;
use shard::storage::discord::Net;
use shard::storage::local::LocalStorage;
use shard::storage::DynStorage;

pub const TOKEN: &str = "FAKE.bot.token-for-tests-only-0000000000";
pub const APP_ID: &str = "1111";
pub const BOT_ID: &str = "1111";
pub const GUILD_ID: &str = "2222";
pub const CHUNK: u64 = 1000;
pub const CAP: usize = 2000;
pub const FAST: RetryPolicy = RetryPolicy { attempts: 3, base_delay: 0.0, max_delay: 0.0 };

pub fn data(size: usize, seed: u64) -> Vec<u8> {
    // a small xorshift: deterministic pseudo-random bytes
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..size)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect()
}

pub fn write(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, bytes).unwrap();
    p
}

pub fn stored_files(root: &Path) -> Vec<PathBuf> {
    fn walk(d: &Path, out: &mut Vec<PathBuf>) {
        if let Ok(rd) = std::fs::read_dir(d) {
            for e in rd.flatten() {
                if e.path().is_dir() {
                    walk(&e.path(), out);
                } else {
                    out.push(e.path());
                }
            }
        }
    }
    let mut out = vec![];
    walk(root, &mut out);
    out
}

pub fn png(w: u32, h: u32) -> Vec<u8> {
    let img = image::RgbImage::from_fn(w, h, |x, y| image::Rgb([(x % 251) as u8, (y % 241) as u8, 120]));
    let mut buf = std::io::Cursor::new(Vec::new());
    img.write_to(&mut buf, image::ImageFormat::Png).unwrap();
    buf.into_inner()
}

/// A library on local storage under `root` (chunk 1000, cap 2000).
pub fn local_library(root: &Path) -> Arc<Library> {
    local_library_with(root, Arc::new(LocalStorage::new(&root.join("s"), CAP).unwrap()), "http://127.0.0.1:9")
}

pub fn local_library_with(root: &Path, adapter: DynStorage, api: &str) -> Arc<Library> {
    let engine = FileEngine::new(
        adapter,
        ManifestStore::open(&root.join("m")).unwrap(),
        CHUNK,
        &root.join("staging"),
        FAST,
        vec![],
        Some(Arc::new(Keyring::open(&root.join("keys")).unwrap())),
        true,
    )
    .unwrap();
    Library::with_engine(root, Net::new(api), engine).unwrap()
}

// --- fake Discord -------------------------------------------------------------------

#[derive(Default)]
pub struct FakeState {
    pub next_id: u64,
    pub channels: HashMap<String, Vec<Value>>,
    pub guild_channels: Vec<Value>,
    pub blobs: HashMap<String, Vec<u8>>,
    pub calls: Vec<String>,
    pub fail_next: Vec<u16>,
    pub can_manage_channels: bool,
    pub can_manage_webhooks: bool,
    pub cdn_seen_auth: Vec<Option<String>>,
    pub webhook_seen_auth: Vec<Option<String>>,
    pub webhooks: HashMap<String, (String, String)>, // id -> (token, channel)
    pub bot_in_guild: bool,
    pub bot_role_permissions: u64,
    pub list_calls: usize,
    pub oauth_codes: HashMap<String, (String, String)>, // code -> (challenge, redirect)
    pub token_forms: Vec<HashMap<String, String>>,
    pub live_tokens: std::collections::HashSet<String>,
    pub revoked: Vec<String>,
    pub oauth_user: Value,
}

pub struct FakeDiscord {
    pub state: Arc<Mutex<FakeState>>,
    pub base: String,
}

impl FakeDiscord {
    pub async fn start() -> FakeDiscord {
        let state = Arc::new(Mutex::new(FakeState {
            next_id: 10_000,
            can_manage_channels: true,
            can_manage_webhooks: true,
            bot_in_guild: true,
            bot_role_permissions: shard::storage::discord::BOT_PERMISSIONS,
            oauth_user: json!({"id": "80351110224678912", "username": "nelly", "global_name": "Nelly", "avatar": "abc"}),
            ..Default::default()
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new()
            .route("/cdn/{*path}", any(cdn))
            .route("/api/v10/{*path}", any(api))
            .with_state((state.clone(), base.clone()));
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        FakeDiscord { state, base }
    }

    pub fn api(&self) -> String {
        format!("{}/api/v10", self.base)
    }

    pub fn net(&self) -> Net {
        Net::new(&self.api())
    }

    pub fn s(&self) -> std::sync::MutexGuard<'_, FakeState> {
        self.state.lock().unwrap()
    }

    /// The person pressing Authorize on discord.com: Discord's redirect back.
    pub fn authorize(&self, url: &str) -> String {
        let q: HashMap<String, String> = url.split_once('?').unwrap().1.split('&').filter_map(|kv| kv.split_once('=')).map(|(k, v)| (k.to_string(), shard::app::api::percent_decode(v))).collect();
        assert_eq!(q["scope"], "identify");
        assert_eq!(q["code_challenge_method"], "S256");
        let mut s = self.s();
        let code = format!("code{}", s.oauth_codes.len() + s.token_forms.len());
        s.oauth_codes.insert(code.clone(), (q["code_challenge"].clone(), q["redirect_uri"].clone()));
        format!("{}?code={code}&state={}&iss=https%3A%2F%2Fdiscord.com", q["redirect_uri"], shard::app::oauth::urlencode(&q["state"]))
    }

    pub fn add_channel(&self, name: &str, overwrites: Value) -> String {
        add_channel(&mut self.s(), name, overwrites)
    }

    pub fn storage(&self, channel: &str) -> Arc<shard::storage::discord::DiscordStorage> {
        Arc::new(shard::storage::discord::DiscordStorage::new(&self.net(), TOKEN, channel, CAP).unwrap())
    }

    pub fn messages(&self, channel: &str) -> usize {
        self.s().channels.get(channel).map(|c| c.len()).unwrap_or(0)
    }
}

fn new_id(s: &mut FakeState) -> String {
    s.next_id += 1;
    s.next_id.to_string()
}

fn add_channel(s: &mut FakeState, name: &str, overwrites: Value) -> String {
    let cid = new_id(s);
    s.channels.insert(cid.clone(), vec![]);
    let ow = if overwrites.is_null() { json!([]) } else { overwrites };
    s.guild_channels.push(json!({"id": cid, "name": name, "type": 0, "permission_overwrites": ow}));
    cid
}

fn j(code: u16, v: Value) -> Response {
    (StatusCode::from_u16(code).unwrap(), axum::Json(v)).into_response()
}

async fn cdn(State((st, _)): State<(Arc<Mutex<FakeState>>, String)>, P(path): P<String>, headers: HeaderMap) -> Response {
    let mut s = st.lock().unwrap();
    s.cdn_seen_auth.push(headers.get("authorization").and_then(|v| v.to_str().ok()).map(String::from));
    let key = format!("/{path}");
    match s.blobs.get(&key) {
        Some(b) => (StatusCode::OK, b.clone()).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

fn parse_multipart(ctype: &str, body: &[u8]) -> (Option<Value>, Option<String>, Option<Vec<u8>>) {
    let boundary = ctype.split("boundary=").nth(1).unwrap_or("").trim_matches('"').to_string();
    let sep = format!("--{boundary}").into_bytes();
    let (mut payload, mut filename, mut data) = (None, None, None);
    let mut parts = Vec::new();
    let mut rest = body;
    while let Some(i) = find(rest, &sep) {
        parts.push(&rest[..i]);
        rest = &rest[i + sep.len()..];
    }
    for part in parts {
        let Some(h) = find(part, b"\r\n\r\n") else { continue };
        let head = String::from_utf8_lossy(&part[..h]).to_string();
        let mut b = &part[h + 4..];
        if b.ends_with(b"\r\n") {
            b = &b[..b.len() - 2];
        }
        if head.contains("name=\"payload_json\"") {
            payload = serde_json::from_slice(b).ok();
        } else if head.contains("name=\"files[0]\"") {
            filename = head.split("filename=\"").nth(1).and_then(|x| x.split('"').next()).map(String::from);
            data = Some(b.to_vec());
        }
    }
    (payload, filename, data)
}

fn find(h: &[u8], n: &[u8]) -> Option<usize> {
    h.windows(n.len()).position(|w| w == n)
}

fn post_message(s: &mut FakeState, base: &str, cid: &str, headers: &HeaderMap, body: &[u8], webhook: Option<&str>) -> Response {
    let ctype = headers.get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let author = webhook.unwrap_or(BOT_ID).to_string();
    if ctype.starts_with("application/json") {
        let v: Value = serde_json::from_slice(body).unwrap_or(json!({}));
        let content = v.get("content").and_then(|c| c.as_str()).unwrap_or("").to_string();
        if content.len() > 2000 {
            return j(400, json!({"message": "content too long"}));
        }
        let mid = new_id(s);
        let mut msg = json!({"id": mid, "channel_id": cid, "author": {"id": author}, "content": content, "attachments": []});
        if let Some(w) = webhook {
            msg["webhook_id"] = json!(w);
        }
        s.channels.get_mut(cid).unwrap().push(msg.clone());
        return j(200, msg);
    }
    let (payload, filename, data) = parse_multipart(&ctype, body);
    let (Some(payload), Some(filename), Some(data)) = (payload, filename, data) else { return j(400, json!({"message": "bad upload"})) };
    assert_eq!(payload["attachments"][0]["filename"], filename);
    let mid = new_id(s);
    let key = format!("/attachments/{cid}/{mid}/{filename}");
    let size = data.len();
    s.blobs.insert(key.clone(), data);
    let mut msg = json!({"id": mid, "channel_id": cid, "author": {"id": author}, "content": "",
                         "attachments": [{"id": mid, "filename": filename, "size": size, "url": format!("{base}/cdn{key}")}]});
    if let Some(name) = payload.get("username") {
        msg["author"]["username"] = name.clone();
    }
    if let Some(w) = webhook {
        msg["webhook_id"] = json!(w);
    }
    s.channels.get_mut(cid).unwrap().push(msg.clone());
    j(200, msg)
}

fn fresh(s: &mut FakeState, msg: &Value) -> Value {
    let mut m = msg.clone();
    if let Some(atts) = m.get_mut("attachments").and_then(|a| a.as_array_mut()) {
        for a in atts {
            let ex = format!("{:x}", (shard::util::now() as i64) + 3600 + {
                s.next_id += 1;
                0
            });
            let u = a["url"].as_str().unwrap_or("").split('?').next().unwrap_or("").to_string();
            a["url"] = json!(format!("{u}?ex={ex}&n={}", s.next_id));
        }
    }
    m
}

fn webhook(s: &mut FakeState, base: &str, method: &Method, path: &str, headers: &HeaderMap, body: &[u8], q: &HashMap<String, String>) -> Response {
    s.webhook_seen_auth.push(headers.get("authorization").and_then(|v| v.to_str().ok()).map(String::from));
    let parts: Vec<&str> = path.trim_start_matches("webhooks/").split('/').collect();
    let (wid, tok) = (parts.first().copied().unwrap_or(""), parts.get(1).copied().unwrap_or(""));
    let mid = if parts.len() >= 4 && parts[2] == "messages" { Some(parts[3].to_string()) } else { None };
    let Some((token, channel)) = s.webhooks.get(wid).cloned() else { return j(404, json!({"message": "Unknown Webhook"})) };
    if token != tok {
        return j(404, json!({"message": "Unknown Webhook"}));
    }
    if !s.fail_next.is_empty() {
        let code = s.fail_next.remove(0);
        return j(code, if code == 429 { json!({"retry_after": 0.01}) } else { json!({}) });
    }
    match (method.as_str(), &mid) {
        ("POST", None) => {
            assert_eq!(q.get("wait").map(|s| s.as_str()), Some("true"));
            post_message(s, base, &channel, headers, body, Some(wid))
        }
        ("DELETE", None) => {
            s.webhooks.remove(wid);
            StatusCode::NO_CONTENT.into_response()
        }
        (_, Some(mid)) => {
            let msgs = s.channels.entry(channel.clone()).or_default();
            let Some(pos) = msgs.iter().position(|m| m["id"] == *mid && m.get("webhook_id").and_then(|w| w.as_str()) == Some(wid)) else {
                return j(404, json!({"message": "Unknown Message"}));
            };
            match method.as_str() {
                "PATCH" => {
                    let v: Value = serde_json::from_slice(body).unwrap_or(json!({}));
                    msgs[pos]["content"] = v["content"].clone();
                    j(200, msgs[pos].clone())
                }
                "DELETE" => {
                    msgs.remove(pos);
                    StatusCode::NO_CONTENT.into_response()
                }
                _ => {
                    let m = msgs[pos].clone();
                    j(200, fresh(s, &m))
                }
            }
        }
        _ => StatusCode::METHOD_NOT_ALLOWED.into_response(),
    }
}

async fn api(State((st, base)): State<(Arc<Mutex<FakeState>>, String)>, method: Method, P(path): P<String>, Query(q): Query<HashMap<String, String>>, headers: HeaderMap, body: Bytes) -> Response {
    let mut s = st.lock().unwrap();
    s.calls.push(format!("{method} /{path}"));
    if path.starts_with("webhooks/") {
        return webhook(&mut s, &base, &method, &path, &headers, &body, &q);
    }
    if path == "oauth2/token" {
        let form: HashMap<String, String> = url_form(&body);
        s.token_forms.push(form.clone());
        let entry = s.oauth_codes.remove(form.get("code").map(|x| x.as_str()).unwrap_or(""));
        let calc = shard::app::oauth::challenge(form.get("code_verifier").map(|x| x.as_str()).unwrap_or(""));
        return match entry {
            Some((challenge, redirect)) if challenge == calc && form.get("redirect_uri") == Some(&redirect) => {
                let tok = format!("access-{}", s.token_forms.len());
                s.live_tokens.insert(tok.clone());
                j(200, json!({"access_token": tok, "token_type": "Bearer", "expires_in": 604800, "refresh_token": "r", "scope": "identify"}))
            }
            _ => j(400, json!({"error": "invalid_grant"})),
        };
    }
    if path == "oauth2/token/revoke" {
        let form = url_form(&body);
        let t = form.get("token").cloned().unwrap_or_default();
        s.live_tokens.remove(&t);
        s.revoked.push(t);
        return j(200, json!({}));
    }
    let auth = headers.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    if let Some(acc) = auth.strip_prefix("Bearer ") {
        if path == "users/@me" {
            return if s.live_tokens.contains(acc) { j(200, s.oauth_user.clone()) } else { j(401, json!({"message": "401: Unauthorized"})) };
        }
    }
    if auth != format!("Bot {TOKEN}") {
        return j(401, json!({"message": "401: Unauthorized"}));
    }
    if !s.fail_next.is_empty() {
        let code = s.fail_next.remove(0);
        return j(code, if code == 429 { json!({"retry_after": 0.01}) } else { json!({}) });
    }
    let p: Vec<&str> = path.split('/').collect();
    match (method.as_str(), p.as_slice()) {
        ("GET", ["oauth2", "applications", "@me"]) => j(200, json!({"id": APP_ID, "name": "SharD Test Bot"})),
        ("GET", ["users", "@me"]) => j(200, json!({"id": BOT_ID})),
        ("GET", ["users", "@me", "guilds"]) => j(200, json!([{"id": GUILD_ID, "name": "SharD"}])),
        ("GET", ["guilds", g, "members", m]) => {
            if *g != GUILD_ID || *m != BOT_ID || !s.bot_in_guild {
                return j(404, json!({"message": "Unknown Member"}));
            }
            j(200, json!({"user": {"id": BOT_ID}, "roles": ["3333"]}))
        }
        ("GET", ["guilds", _, "roles"]) => j(200, json!([
            {"id": GUILD_ID, "name": "@everyone", "permissions": (1u64 << 10).to_string()},
            {"id": "3333", "name": "SharD Bot", "permissions": s.bot_role_permissions.to_string()},
        ])),
        (m, ["guilds", g, "channels"]) => {
            if *g != GUILD_ID {
                return j(404, json!({}));
            }
            if m == "GET" {
                let chans: Vec<Value> = s
                    .guild_channels
                    .clone()
                    .into_iter()
                    .map(|mut c| {
                        let id = c["id"].as_str().unwrap().to_string();
                        let max = s.channels.get(&id).and_then(|msgs| msgs.iter().filter_map(|m| m["id"].as_str().and_then(|x| x.parse::<u64>().ok())).max());
                        c["last_message_id"] = max.map(|x| json!(x.to_string())).unwrap_or(Value::Null);
                        c
                    })
                    .collect();
                return j(200, json!(chans));
            }
            if !s.can_manage_channels {
                return StatusCode::FORBIDDEN.into_response();
            }
            let v: Value = serde_json::from_slice(&body).unwrap();
            add_channel(&mut s, v["name"].as_str().unwrap(), v["permission_overwrites"].clone());
            j(201, s.guild_channels.last().unwrap().clone())
        }
        (m, ["channels", cid]) => {
            let cid = cid.to_string();
            if m == "DELETE" {
                if s.channels.remove(&cid).is_none() {
                    return StatusCode::NOT_FOUND.into_response();
                }
                s.guild_channels.retain(|c| c["id"] != cid);
                s.webhooks.retain(|_, v| v.1 != cid);
                return j(200, json!({"id": cid}));
            }
            j(if s.channels.contains_key(&cid) { 200 } else { 404 }, json!({}))
        }
        ("POST", ["channels", cid, "webhooks"]) => {
            let cid = cid.to_string();
            if !s.channels.contains_key(&cid) {
                return StatusCode::NOT_FOUND.into_response();
            }
            if !s.can_manage_webhooks {
                return StatusCode::FORBIDDEN.into_response();
            }
            let wid = new_id(&mut s);
            let token = format!("tok-{wid}-{}", "x".repeat(40));
            s.webhooks.insert(wid.clone(), (token.clone(), cid.clone()));
            j(200, json!({"id": wid, "token": token, "channel_id": cid}))
        }
        (m, ["channels", cid, "messages"]) => {
            let cid = cid.to_string();
            if !s.channels.contains_key(&cid) {
                return StatusCode::NOT_FOUND.into_response();
            }
            if m == "POST" {
                return post_message(&mut s, &base, &cid, &headers, &body, None);
            }
            let mut msgs = s.channels[&cid].clone();
            msgs.sort_by_key(|x| std::cmp::Reverse(x["id"].as_str().unwrap().parse::<u64>().unwrap()));
            let limit: usize = q.get("limit").and_then(|l| l.parse().ok()).unwrap_or(50);
            if let Some(b) = q.get("before").and_then(|b| b.parse::<u64>().ok()) {
                msgs.retain(|x| x["id"].as_str().unwrap().parse::<u64>().unwrap() < b);
            }
            if let Some(a) = q.get("after").and_then(|a| a.parse::<u64>().ok()) {
                msgs.retain(|x| x["id"].as_str().unwrap().parse::<u64>().unwrap() > a);
                msgs.sort_by_key(|x| x["id"].as_str().unwrap().parse::<u64>().unwrap());
                msgs.truncate(limit);
                msgs.reverse();
            }
            s.list_calls += 1;
            msgs.truncate(limit);
            j(200, json!(msgs))
        }
        (m, ["channels", cid, "messages", mid]) => {
            let (cid, mid) = (cid.to_string(), mid.to_string());
            let Some(msgs) = s.channels.get(&cid) else { return StatusCode::NOT_FOUND.into_response() };
            let Some(pos) = msgs.iter().position(|x| x["id"] == mid) else { return StatusCode::NOT_FOUND.into_response() };
            match m {
                "DELETE" => {
                    s.channels.get_mut(&cid).unwrap().remove(pos);
                    StatusCode::NO_CONTENT.into_response()
                }
                "PATCH" => {
                    let msg = &s.channels[&cid][pos];
                    if msg["author"]["id"] != BOT_ID || msg.get("webhook_id").is_some() {
                        return j(403, json!({"message": "Cannot edit a message authored by another user"}));
                    }
                    let v: Value = serde_json::from_slice(&body).unwrap();
                    s.channels.get_mut(&cid).unwrap()[pos]["content"] = v["content"].clone();
                    j(200, s.channels[&cid][pos].clone())
                }
                _ => {
                    let msg = s.channels[&cid][pos].clone();
                    j(200, fresh(&mut s, &msg))
                }
            }
        }
        _ => j(404, json!({"message": format!("no fake route for /{path}")})),
    }
}

fn url_form(body: &[u8]) -> HashMap<String, String> {
    String::from_utf8_lossy(body)
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, v)| (shard::app::api::percent_decode(k), shard::app::api::percent_decode(v)))
        .collect()
}

// --- the HTTP API on a free port ------------------------------------------------------------

pub const APP_TOKEN: &str = "tttttttttttttttttttttttttttttttt";

pub struct Server {
    pub base: String,
    pub http: reqwest::Client,
    pub state: Arc<shard::app::state::AppState>,
}

impl Server {
    pub fn url(&self, path: &str) -> String {
        format!("{}{}", self.base, path)
    }

    pub fn get(&self, path: &str) -> reqwest::RequestBuilder {
        self.http.get(self.url(path)).header("X-SharD-Token", APP_TOKEN)
    }

    pub fn post(&self, path: &str) -> reqwest::RequestBuilder {
        self.http.post(self.url(path)).header("X-SharD-Token", APP_TOKEN).header("Content-Type", "application/json")
    }

    pub fn put(&self, path: &str) -> reqwest::RequestBuilder {
        self.http.put(self.url(path)).header("X-SharD-Token", APP_TOKEN).header("Content-Type", "application/json")
    }

    pub fn req(&self, m: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.http.request(m, self.url(path)).header("X-SharD-Token", APP_TOKEN).header("Content-Type", "application/json")
    }

    pub async fn json(&self, r: reqwest::RequestBuilder) -> (u16, Value) {
        let resp = r.send().await.unwrap();
        let s = resp.status().as_u16();
        let b = resp.bytes().await.unwrap();
        (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
    }
}

/// Serve the API for an app state (signed in or not).
pub async fn serve(state: Arc<shard::app::state::AppState>, api_net: Option<Net>) -> Server {
    let updater = Arc::new(shard::updates::Updater::new("0.5.0", None));
    let mut api = shard::app::api::Api::new(state.clone(), APP_TOKEN.into(), 100_000_000, updater);
    if let Some(net) = api_net {
        let (n1, n2) = (net.clone(), net);
        api.make_setup = Box::new(move |t| shard::storage::discord::DiscordSetup::new(&n1, t));
        api.make_adapter = Box::new(move |t, ch, cap| Ok(Arc::new(shard::storage::discord::DiscordStorage::new(&n2, t, ch, cap)?) as DynStorage));
    }
    api.open_dir = Some(state.root.join("open"));
    let app = shard::app::api::router(Arc::new(api));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(l, app).await.unwrap();
    });
    Server { base, http: reqwest::Client::new(), state }
}

/// A signed-in app state whose library lives in `root/users/<id>`.
pub async fn signed_in(root: &Path, net: Net) -> Arc<shard::app::state::AppState> {
    let mut st = shard::app::state::AppState::new(root, "http://127.0.0.1:53134/auth/callback", "", net);
    st.start_services = false;
    let st = Arc::new(st);
    let uid = "123456789012345678";
    let udir = root.join("users").join(uid);
    std::fs::create_dir_all(&udir).unwrap();
    std::fs::write(udir.join("profile.json"), json!({"id": uid, "username": "ana", "display_name": "Ana", "avatar": null}).to_string()).unwrap();
    std::fs::write(root.join("session.json"), json!({"user_id": uid}).to_string()).unwrap();
    assert!(st.resume().await);
    st
}

// --- local storage with a hook before each put (pause, stop, fail) ----------------------

pub type PutHook = Box<dyn Fn(u64) + Send + Sync>;

pub struct Hooked {
    pub inner: LocalStorage,
    pub hook: Mutex<Option<Arc<PutHook>>>,
}

impl Hooked {
    pub fn new(root: &Path, plan: shard::storage::local::FaultPlan) -> Arc<Hooked> {
        Arc::new(Hooked { inner: LocalStorage::new(root, CAP).unwrap().with_faults(plan), hook: Mutex::new(None) })
    }

    pub fn set(&self, f: impl Fn(u64) + Send + Sync + 'static) {
        *self.hook.lock().unwrap() = Some(Arc::new(Box::new(f)));
    }

    pub fn puts(&self) -> u64 {
        self.inner.put_calls.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn gets(&self) -> u64 {
        self.inner.get_calls.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl shard::storage::Storage for Hooked {
    fn caps(&self) -> &shard::storage::Caps {
        self.inner.caps()
    }
    fn put(&self, data: bytes::Bytes) -> futures_util::future::BoxFuture<'_, shard::error::Result<String>> {
        let h = self.hook.lock().unwrap().clone();
        let n = self.puts() + 1;
        Box::pin(async move {
            if let Some(h) = h {
                tokio::task::block_in_place(|| h(n));
            }
            self.inner.put(data).await
        })
    }
    fn get<'a>(&'a self, r: &'a str) -> futures_util::future::BoxFuture<'a, shard::error::Result<bytes::Bytes>> {
        self.inner.get(r)
    }
    fn delete<'a>(&'a self, r: &'a str) -> futures_util::future::BoxFuture<'a, shard::error::Result<()>> {
        self.inner.delete(r)
    }
    fn health(&self) -> futures_util::future::BoxFuture<'_, bool> {
        self.inner.health()
    }
    fn list_refs(&self) -> futures_util::future::BoxFuture<'_, shard::error::Result<Vec<String>>> {
        self.inner.list_refs()
    }
    fn remove_stale_temp_files(&self) -> usize {
        self.inner.remove_stale_temp_files()
    }
}

/// A library like `local_library` but with a chosen adapter and engine retry.
pub fn library_on(root: &Path, adapter: DynStorage, retry: RetryPolicy) -> Arc<Library> {
    let engine = FileEngine::new(
        adapter,
        ManifestStore::open(&root.join("manifests")).unwrap(),
        CHUNK,
        &root.join("staging"),
        retry,
        vec![],
        Some(Arc::new(Keyring::open(&root.join("keys")).unwrap())),
        true,
    )
    .unwrap();
    Library::with_engine(root, Net::new("http://127.0.0.1:9"), engine).unwrap()
}

// --- several "PCs" sharing one fake Discord ------------------------------------------------

pub async fn pc(fake: &FakeDiscord, root: &Path) -> Server {
    std::env::set_var("CHUNK_SIZE_BYTES", "1000");
    std::env::set_var("LOCAL_OBJECT_LIMIT_BYTES", "2000");
    std::env::set_var("DISCORD_MAX_UPLOAD_BYTES", "2000");
    let st = signed_in(root, fake.net()).await;
    serve(st, Some(fake.net())).await
}

pub async fn connect(s: &Server) -> Value {
    let (c, v) = s.json(s.post("/api/settings/discord/connect").json(&json!({"bot_token": TOKEN, "server_id": GUILD_ID, "server_name": "SharD"}))).await;
    assert_eq!(c, 200, "{v}");
    v
}

pub fn index_channel(fake: &FakeDiscord) -> String {
    fake.s().guild_channels.iter().find(|c| c["name"] == "shard-index").map(|c| c["id"].as_str().unwrap().to_string()).unwrap()
}

pub async fn upload(s: &Server, name: &str, body: &[u8], folder: &str) -> Value {
    let r = s.http.post(s.url(&format!("/api/files?name={}&folder={folder}", shard::app::oauth::urlencode(name)))).header("X-SharD-Token", APP_TOKEN).body(body.to_vec()).send().await.unwrap();
    assert_eq!(r.status(), 201, "{}", r.text().await.unwrap());
    r.json().await.unwrap()
}
