//! Discord storage: each piece is one attachment posted by the user's own bot
//! (`Authorization: Bot <token>`, never a user token). References are
//! `<channel id>:<message id>`. Attachment links are signed and expire, so a
//! fresh one is fetched when needed and the bot token is never sent to the CDN.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use futures_util::future::BoxFuture;
use reqwest::{Method, RequestBuilder, Response, StatusCode};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::ratelimit::{AdaptiveConcurrency, RateLimiter};
use super::{Caps, Storage};
use crate::error::{Error, Result};
use crate::util;

pub const API_BASE: &str = "https://discord.com/api/v10";
pub const DEFAULT_MAX_UPLOAD_BYTES: usize = 20 * 1024 * 1024;
pub const USER_AGENT: &str = "DiscordBot (https://github.com/shard-cloud, 0.1)";
const MAX_429_WAITS: usize = 5;
const URL_MARGIN: f64 = 120.0;
const URL_DEFAULT_LIFE: f64 = 600.0;
const PAGE: usize = 100;

pub const VIEW_CHANNEL: u64 = 1 << 10;
pub const CHANNEL_BOT_ALLOW: u64 = (1 << 10) | (1 << 11) | (1 << 15) | (1 << 16);
pub const BOT_PERMISSIONS: u64 = (1 << 10) | (1 << 11) | (1 << 15) | (1 << 16) | (1 << 4) | (1 << 29);
pub const ADMINISTRATOR: u64 = 1 << 3;
pub const PERMISSION_NAMES: [(u64, &str); 6] = [
    (1 << 10, "View Channels"),
    (1 << 11, "Send Messages"),
    (1 << 15, "Attach Files"),
    (1 << 16, "Read Message History"),
    (1 << 4, "Manage Channels"),
    (1 << 29, "Manage Webhooks"),
];
pub const STORAGE_CHANNEL_NAME: &str = "shard-storage";
pub const INDEX_CHANNEL_NAME: &str = "shard-index";

pub fn channel_topic(name: &str) -> &'static str {
    match name {
        STORAGE_CHANNEL_NAME => "SharD file storage. Messages here are encrypted file pieces; deleting them breaks files.",
        INDEX_CHANNEL_NAME => "SharD file list backup (encrypted). Needed to restore your files on another PC.",
        _ => "SharD",
    }
}

/// The HTTP client and API address shared by everything that talks to Discord.
#[derive(Clone)]
pub struct Net {
    pub http: reqwest::Client,
    pub api: String,
}

impl Net {
    pub fn new(api: &str) -> Net {
        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .pool_max_idle_per_host(16)
            .pool_idle_timeout(std::time::Duration::from_secs(60))
            .connect_timeout(std::time::Duration::from_secs(20))
            .build()
            .expect("HTTP client");
        Net { http, api: api.trim_end_matches('/').to_string() }
    }

    pub fn discord() -> Net {
        Net::new(API_BASE)
    }
}

pub fn transport_err(e: reqwest::Error, what: &str) -> Error {
    let kind = if e.is_timeout() {
        "ReadTimeout"
    } else if e.is_connect() {
        "ConnectError"
    } else {
        "NetworkError"
    };
    Error::Transient(format!("{what}: {kind}"))
}

pub fn retry_after_of(body: &Value, headers: &reqwest::header::HeaderMap) -> f64 {
    let v = body.get("retry_after").and_then(|v| v.as_f64()).or_else(|| {
        headers.get("retry-after").and_then(|v| v.to_str().ok()).and_then(|s| s.parse().ok())
    });
    v.unwrap_or(1.0).clamp(0.05, 60.0)
}

fn route_of(method: &Method, url: &str, api: &str) -> String {
    let path = url.strip_prefix(api).unwrap_or(url).split('?').next().unwrap_or("");
    let mut out = String::new();
    let mut parts = path.split('/').peekable();
    let mut prev = "";
    while let Some(p) = parts.next() {
        if prev == "messages" && !p.is_empty() && p.bytes().all(|c| c.is_ascii_digit()) {
            out.push_str(":id");
        } else {
            out.push_str(p);
        }
        if parts.peek().is_some() {
            out.push('/');
        }
        prev = p;
    }
    format!("{method} {out}")
}

/// `<channel>:<message>` into its two snowflakes.
pub fn ref_parts(r: &str) -> Result<(&str, &str)> {
    match r.split_once(':') {
        Some((c, m)) if util::is_snowflake(c) && util::is_snowflake(m) => Ok((c, m)),
        _ => Err(Error::Storage(format!("Invalid storage reference: {r:?}"))),
    }
}

/// When a signed CDN link expires (`ex=<hex unix time>`).
pub fn url_expiry(url: &str) -> f64 {
    let now = util::now();
    if let Some(q) = url.split_once('?').map(|x| x.1) {
        for kv in q.split('&') {
            if let Some(v) = kv.strip_prefix("ex=") {
                if let Ok(t) = i64::from_str_radix(v, 16) {
                    let t = t as f64;
                    if now - 86_400.0 < t && t < now + 30.0 * 86_400.0 {
                        return t;
                    }
                }
            }
        }
    }
    now + URL_DEFAULT_LIFE
}

pub fn piece_name() -> String {
    format!("shard-{}.bin", util::new_id())
}

pub fn is_piece_name(name: &str) -> bool {
    name.strip_prefix("shard-").and_then(|r| r.strip_suffix(".bin")).map(util::is_id).unwrap_or(false)
}

pub struct DiscordStorage {
    net: Net,
    token: String,
    pub channel_id: String,
    caps: Caps,
    pub limiter: RateLimiter,
    pub parallel: AdaptiveConcurrency,
    urls: Mutex<HashMap<String, (String, f64)>>,
    me: Mutex<Option<String>>,
}

impl std::fmt::Debug for DiscordStorage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "DiscordStorage(channel_id={:?})", self.channel_id) // never show the token
    }
}

impl DiscordStorage {
    pub fn new(net: &Net, bot_token: &str, channel_id: &str, max_object_bytes: usize) -> Result<DiscordStorage> {
        if bot_token.is_empty() || bot_token.to_lowercase().starts_with("bot ") {
            return Err(Error::Invalid("Pass the bare bot token (without the 'Bot ' prefix)".into()));
        }
        if !util::is_snowflake(channel_id) {
            return Err(Error::Invalid("channel_id must be a Discord channel ID (digits)".into()));
        }
        Ok(DiscordStorage {
            net: net.clone(),
            token: bot_token.to_string(),
            channel_id: channel_id.to_string(),
            caps: Caps { name: "discord".into(), max_object_bytes, can_list: true },
            limiter: RateLimiter::default(),
            parallel: AdaptiveConcurrency::new(4, 1, 8),
            urls: Mutex::new(HashMap::new()),
            me: Mutex::new(None),
        })
    }

    fn api(&self, path: &str) -> String {
        format!("{}{}", self.net.api, path)
    }

    /// One API call: waits for the route's bucket, waits out 429s, turns
    /// network and 5xx errors into transient ones.
    async fn request(&self, method: Method, url: String, build: impl Fn(RequestBuilder) -> RequestBuilder) -> Result<Response> {
        let route = route_of(&method, &url, &self.net.api);
        for _ in 0..=MAX_429_WAITS {
            self.limiter.acquire(&route).await;
            let req = self
                .net
                .http
                .request(method.clone(), &url)
                .header("Authorization", format!("Bot {}", self.token))
                .timeout(std::time::Duration::from_secs(60));
            let resp = build(req).send().await.map_err(|e| transport_err(e, "Discord request failed"))?;
            self.limiter.update(&route, resp.headers());
            let status = resp.status();
            if status == StatusCode::TOO_MANY_REQUESTS {
                let headers = resp.headers().clone();
                let body: Value = resp.json().await.unwrap_or(Value::Null);
                self.limiter.limited(&route, retry_after_of(&body, &headers), body.get("global").and_then(|g| g.as_bool()).unwrap_or(false));
                self.parallel.on_limited();
                continue;
            }
            if status.is_server_error() {
                return Err(Error::Transient(format!("Discord returned {}", status.as_u16())));
            }
            if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
                return Err(Error::Auth(format!(
                    "Discord refused the request ({}). Check the bot token and that the bot can view, send messages and attach files in the channel.",
                    status.as_u16()
                )));
            }
            if status == StatusCode::PAYLOAD_TOO_LARGE {
                return Err(Error::TooLarge("Discord rejected the upload as too large".into()));
            }
            self.parallel.on_success();
            return Ok(resp);
        }
        Err(Error::Transient("Discord kept rate limiting the request".into()))
    }

    async fn message(&self, r: &str) -> Result<Value> {
        let (c, m) = ref_parts(r)?;
        let resp = self.request(Method::GET, self.api(&format!("/channels/{c}/messages/{m}")), |b| b).await?;
        match resp.status().as_u16() {
            200 => resp.json().await.map_err(|e| transport_err(e, "Discord answer")),
            404 => Err(Error::ObjectNotFound(r.into())),
            s => Err(Error::Storage(format!("Discord returned {s} for message lookup"))),
        }
    }

    fn remember_url(&self, r: &str, url: &str) {
        let mut urls = self.urls.lock().unwrap();
        urls.insert(r.to_string(), (url.to_string(), url_expiry(url)));
        if urls.len() > 20_000 {
            let drop: Vec<String> = urls.keys().take(5_000).cloned().collect();
            for k in drop {
                urls.remove(&k);
            }
        }
    }

    fn cached_url(&self, r: &str) -> Option<String> {
        let urls = self.urls.lock().unwrap();
        urls.get(r).filter(|(_, exp)| exp - URL_MARGIN > util::now()).map(|(u, _)| u.clone())
    }

    fn forget_url(&self, r: &str) {
        self.urls.lock().unwrap().remove(r);
    }

    async fn fresh_url(&self, r: &str) -> Result<String> {
        let msg = self.message(r).await?;
        msg.get("attachments")
            .and_then(|a| a.get(0))
            .and_then(|a| a.get("url"))
            .and_then(|u| u.as_str())
            .map(|s| s.to_string())
            .ok_or_else(|| Error::ObjectNotFound(r.into()))
    }

    async fn cdn_get(&self, url: &str) -> Result<Response> {
        self.net
            .http
            .get(url)
            .timeout(std::time::Duration::from_secs(120))
            .send()
            .await
            .map_err(|e| transport_err(e, "Download failed"))
    }

    /// The CDN answer for a piece, using a cached link while it is valid.
    async fn download(&self, r: &str) -> Result<Response> {
        for attempt in 0..2 {
            let (url, cached) = match self.cached_url(r) {
                Some(u) if attempt == 0 => (u, true),
                _ => (self.fresh_url(r).await?, false),
            };
            let resp = self.cdn_get(&url).await?;
            let s = resp.status().as_u16();
            if cached && matches!(s, 403 | 404 | 410) {
                self.forget_url(r); // the link went stale: ask again
                continue;
            }
            if s == 404 {
                return Err(Error::ObjectNotFound(r.into()));
            }
            if s != 200 {
                return Err(Error::Transient(format!("Discord CDN returned {s}")));
            }
            return Ok(resp);
        }
        Err(Error::Transient("Discord CDN link kept going stale".into()))
    }

    async fn me(&self) -> Result<String> {
        if let Some(id) = self.me.lock().unwrap().clone() {
            return Ok(id);
        }
        let resp = self.request(Method::GET, self.api("/users/@me"), |b| b).await?;
        let v: Value = resp.json().await.map_err(|e| transport_err(e, "Discord answer"))?;
        let id = util::as_str(v.get("id")).to_string();
        *self.me.lock().unwrap() = Some(id.clone());
        Ok(id)
    }
}

impl Storage for DiscordStorage {
    fn caps(&self) -> &Caps {
        &self.caps
    }

    fn put(&self, data: Bytes) -> BoxFuture<'_, Result<String>> {
        Box::pin(async move {
            if data.len() > self.caps.max_object_bytes {
                return Err(Error::TooLarge(format!(
                    "Object of {} bytes exceeds cap of {}",
                    data.len(),
                    self.caps.max_object_bytes
                )));
            }
            let filename = piece_name();
            let payload = format!(r#"{{"attachments":[{{"id":0,"filename":"{filename}"}}],"flags":4096}}"#);
            let url = self.api(&format!("/channels/{}/messages", self.channel_id));
            let len = data.len() as u64;
            let resp = self
                .request(Method::POST, url, |b| {
                    let part = reqwest::multipart::Part::stream_with_length(data.clone(), len)
                        .file_name(filename.clone())
                        .mime_str("application/octet-stream")
                        .unwrap();
                    b.multipart(reqwest::multipart::Form::new().text("payload_json", payload.clone()).part("files[0]", part))
                })
                .await?;
            let s = resp.status().as_u16();
            if s != 200 && s != 201 {
                return Err(Error::Storage(format!("Discord upload failed with {s}")));
            }
            let msg: Value = resp.json().await.map_err(|e| transport_err(e, "Discord answer"))?;
            let atts = msg.get("attachments").and_then(|a| a.as_array()).cloned().unwrap_or_default();
            if atts.len() != 1 || atts[0].get("size").and_then(|s| s.as_u64()) != Some(data.len() as u64) {
                return Err(Error::Transient("Discord did not confirm the attachment".into()));
            }
            let r = format!("{}:{}", self.channel_id, util::as_str(msg.get("id")));
            if let Some(u) = atts[0].get("url").and_then(|u| u.as_str()) {
                self.remember_url(&r, u);
            }
            Ok(r)
        })
    }

    fn get<'a>(&'a self, r: &'a str) -> BoxFuture<'a, Result<Bytes>> {
        Box::pin(async move {
            let resp = self.download(r).await?;
            resp.bytes().await.map_err(|e| transport_err(e, "Download failed"))
        })
    }

    fn sha256_of<'a>(&'a self, r: &'a str) -> BoxFuture<'a, Result<String>> {
        Box::pin(async move {
            let mut resp = self.download(r).await?;
            let mut h = Sha256::new();
            while let Some(block) = resp.chunk().await.map_err(|e| transport_err(e, "Download failed"))? {
                h.update(&block);
            }
            Ok(hex::encode(h.finalize()))
        })
    }

    fn delete<'a>(&'a self, r: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let (c, m) = ref_parts(r)?;
            self.forget_url(r);
            let resp = self.request(Method::DELETE, self.api(&format!("/channels/{c}/messages/{m}")), |b| b).await?;
            match resp.status().as_u16() {
                200 | 204 | 404 => Ok(()),
                s => Err(Error::Storage(format!("Discord delete failed with {s}"))),
            }
        })
    }

    fn health(&self) -> BoxFuture<'_, bool> {
        Box::pin(async move {
            match self.request(Method::GET, self.api(&format!("/channels/{}", self.channel_id)), |b| b).await {
                Ok(r) => r.status() == StatusCode::OK,
                Err(_) => false,
            }
        })
    }

    fn list_refs(&self) -> BoxFuture<'_, Result<Vec<String>>> {
        self.list_refs_since(0)
    }

    fn list_refs_since(&self, message: u64) -> BoxFuture<'_, Result<Vec<String>>> {
        Box::pin(async move {
            let me = self.me().await?;
            let mut out = Vec::new();
            let mut before: Option<String> = None;
            loop {
                let url = self.api(&format!("/channels/{}/messages", self.channel_id));
                let b2 = before.clone();
                let resp = self
                    .request(Method::GET, url, |b| {
                        let mut q = vec![("limit", "100".to_string())];
                        if let Some(x) = &b2 {
                            q.push(("before", x.clone()));
                        }
                        b.query(&q)
                    })
                    .await?;
                if resp.status() != StatusCode::OK {
                    return Err(Error::Storage(format!("Discord returned {} listing messages", resp.status().as_u16())));
                }
                let page: Vec<Value> = resp.json().await.map_err(|e| transport_err(e, "Discord answer"))?;
                let new = |m: &Value| util::as_str(m.get("id")).parse::<u64>().is_ok_and(|id| id > message);
                for msg in page.iter().filter(|m| new(m)) {
                    let atts = msg.get("attachments").and_then(|a| a.as_array());
                    let author = msg.get("author").and_then(|a| a.get("id")).and_then(|i| i.as_str()).unwrap_or("");
                    if let Some(atts) = atts {
                        if author == me && atts.len() == 1 && is_piece_name(util::as_str(atts[0].get("filename"))) {
                            out.push(format!("{}:{}", self.channel_id, util::as_str(msg.get("id"))));
                        }
                    }
                }
                // newest first: an older message ends the search
                if page.len() < 100 || !page.last().is_some_and(new) {
                    return Ok(out);
                }
                before = page.last().map(|m| util::as_str(m.get("id")).to_string());
            }
        })
    }

    fn prefetch<'a>(&'a self, refs: &'a [String]) -> BoxFuture<'a, usize> {
        Box::pin(async move {
            let mut wanted: HashMap<String, HashSet<u64>> = HashMap::new();
            for r in refs {
                if self.cached_url(r).is_some() {
                    continue;
                }
                if let Ok((c, m)) = ref_parts(r) {
                    wanted.entry(c.to_string()).or_default().insert(m.parse().unwrap_or(0));
                }
            }
            let mut found = 0;
            for (channel, ids) in wanted {
                let (mut after, top) = (ids.iter().min().copied().unwrap_or(1).saturating_sub(1), ids.iter().max().copied().unwrap_or(0));
                let budget = 3 * ids.len().div_ceil(PAGE) + 2;
                let mut pages = 0;
                while after < top && pages < budget {
                    pages += 1;
                    let url = self.api(&format!("/channels/{channel}/messages"));
                    let a = after;
                    let resp = match self.request(Method::GET, url, |b| b.query(&[("limit", PAGE.to_string()), ("after", a.to_string())])).await {
                        Ok(r) if r.status() == StatusCode::OK => r,
                        _ => break,
                    };
                    let page: Vec<Value> = match resp.json().await {
                        Ok(p) => p,
                        Err(_) => break,
                    };
                    if page.is_empty() {
                        break;
                    }
                    for msg in &page {
                        let mid: u64 = util::as_str(msg.get("id")).parse().unwrap_or(0);
                        if ids.contains(&mid) {
                            if let Some(u) = msg.get("attachments").and_then(|a| a.get(0)).and_then(|a| a.get("url")).and_then(|u| u.as_str()) {
                                self.remember_url(&format!("{channel}:{mid}"), u);
                                found += 1;
                            }
                        }
                        after = after.max(mid);
                    }
                    if page.len() < PAGE {
                        break;
                    }
                }
            }
            found
        })
    }

    fn parallel(&self) -> Option<&AdaptiveConcurrency> {
        Some(&self.parallel)
    }
}

// --- setup helpers (the Storage screen) ------------------------------------------

/// Checks a bot token, lists the bot's servers and prepares channels. The
/// token is only ever sent to Discord's API.
pub struct DiscordSetup {
    pub net: Net,
    token: String,
}

impl DiscordSetup {
    pub fn new(net: &Net, bot_token: &str) -> DiscordSetup {
        DiscordSetup { net: net.clone(), token: bot_token.to_string() }
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}{}", self.net.api, path)
    }

    pub fn req(&self, method: Method, path: &str) -> RequestBuilder {
        self.net
            .http
            .request(method, self.url(path))
            .header("Authorization", format!("Bot {}", self.token))
            .timeout(std::time::Duration::from_secs(30))
    }

    async fn get(&self, path: &str) -> Result<(u16, Value)> {
        // Asking again is safe for a GET. A kept-open connection can be closed by
        // the other side at the moment it is used again, which isn't "unreachable".
        let mut tries = 0;
        let resp = loop {
            match self.req(Method::GET, path).send().await {
                Ok(r) => break r,
                Err(e) if tries < 2 && !e.is_timeout() => {
                    tries += 1;
                    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                }
                Err(_) => return Err(Error::Transient("Could not reach Discord".into())),
            }
        };
        let s = resp.status().as_u16();
        if s == 401 {
            return Err(Error::Auth("Discord did not accept this bot token".into()));
        }
        Ok((s, resp.json().await.unwrap_or(Value::Null)))
    }

    pub async fn describe(&self) -> Result<Value> {
        let (s, app) = self.get("/oauth2/applications/@me").await?;
        if s != 200 {
            return Err(Error::Storage(format!("Discord returned {s} for the application")));
        }
        let app_id = util::as_str(app.get("id")).to_string();
        let (gs, guilds) = self.get("/users/@me/guilds").await?;
        let servers: Vec<Value> = if gs == 200 {
            guilds
                .as_array()
                .map(|a| a.iter().map(|g| json!({"id": g.get("id"), "name": g.get("name")})).collect())
                .unwrap_or_default()
        } else {
            vec![]
        };
        Ok(json!({
            "bot_name": app.get("name").and_then(|n| n.as_str()).unwrap_or("bot"),
            "application_id": app_id,
            "invite_url": format!("https://discord.com/oauth2/authorize?client_id={app_id}&scope=bot&permissions={BOT_PERMISSIONS}"),
            "servers": servers,
        }))
    }

    pub async fn invite_url(&self, guild_id: Option<&str>) -> Result<String> {
        let (s, app) = self.get("/oauth2/applications/@me").await?;
        if s != 200 {
            return Err(Error::Storage(format!("Discord returned {s} for the application")));
        }
        let mut url = format!(
            "https://discord.com/oauth2/authorize?client_id={}&scope=bot&permissions={BOT_PERMISSIONS}",
            util::as_str(app.get("id"))
        );
        if let Some(g) = guild_id.filter(|g| util::is_snowflake(g)) {
            url.push_str(&format!("&guild_id={g}"));
        }
        Ok(url)
    }

    /// Does the bot have every server-wide permission SharD needs?
    pub async fn permission_check(&self, guild_id: &str) -> Result<Value> {
        if !util::is_snowflake(guild_id) {
            return Err(Error::Invalid("Invalid server id".into()));
        }
        let (s, me) = self.get("/users/@me").await?;
        if s != 200 {
            return Err(Error::Storage(format!("Discord returned {s} for the bot user")));
        }
        let (ms, member) = self.get(&format!("/guilds/{guild_id}/members/{}", util::as_str(me.get("id")))).await?;
        if ms == 403 || ms == 404 {
            return Ok(json!({"ok": false, "in_server": false, "missing": [], "invite_url": self.invite_url(Some(guild_id)).await?}));
        }
        let (rs, roles) = self.get(&format!("/guilds/{guild_id}/roles")).await?;
        if ms != 200 || rs != 200 {
            return Err(Error::Storage("Discord didn't say what the bot is allowed to do".into()));
        }
        let mut mine: HashSet<String> =
            member.get("roles").and_then(|r| r.as_array()).map(|a| a.iter().map(|x| util::as_str(Some(x)).to_string()).collect()).unwrap_or_default();
        mine.insert(guild_id.to_string());
        let mut perms = 0u64;
        for role in roles.as_array().cloned().unwrap_or_default() {
            let id = match role.get("id") {
                Some(Value::String(s)) => s.clone(),
                Some(v) => v.to_string(),
                None => continue,
            };
            if mine.contains(&id) {
                perms |= util::as_str(role.get("permissions")).parse::<u64>().unwrap_or(0);
            }
        }
        if perms & ADMINISTRATOR != 0 {
            perms = BOT_PERMISSIONS;
        }
        let missing: Vec<&str> = PERMISSION_NAMES.iter().filter(|(bit, _)| BOT_PERMISSIONS & bit != 0 && perms & bit == 0).map(|(_, n)| *n).collect();
        let invite = if missing.is_empty() { Value::Null } else { Value::String(self.invite_url(Some(guild_id)).await?) };
        Ok(json!({"ok": missing.is_empty(), "in_server": true, "missing": missing, "invite_url": invite}))
    }

    /// Find or create a private SharD text channel (#shard-storage by default).
    pub async fn ensure_storage_channel(&self, guild_id: &str, name: &str) -> Result<Value> {
        if !util::is_snowflake(guild_id) {
            return Err(Error::Invalid("Invalid server id".into()));
        }
        let (s, chans) = self.get(&format!("/guilds/{guild_id}/channels")).await?;
        if s == 403 || s == 404 {
            return Err(Error::Auth("The bot is not in that server, or cannot see its channels".into()));
        }
        for ch in chans.as_array().cloned().unwrap_or_default() {
            if ch.get("type").and_then(|t| t.as_i64()) == Some(0) && util::as_str(ch.get("name")) == name {
                return Ok(json!({"id": ch.get("id"), "name": ch.get("name"), "created": false,
                                 "private": hidden_from_everyone(&ch, guild_id)}));
            }
        }
        self.create_private_channel(guild_id, name, channel_topic(name)).await
    }

    /// A new text channel only this bot can see (needs Manage Channels).
    pub async fn create_private_channel(&self, guild_id: &str, name: &str, topic: &str) -> Result<Value> {
        if !util::is_snowflake(guild_id) {
            return Err(Error::Invalid("Invalid server id".into()));
        }
        let (s, me) = self.get("/users/@me").await?;
        if s != 200 {
            return Err(Error::Storage(format!("Discord returned {s} for the bot user")));
        }
        let overwrites = json!([
            {"id": guild_id, "type": 0, "allow": "0", "deny": VIEW_CHANNEL.to_string()},
            {"id": util::as_str(me.get("id")), "type": 1, "allow": CHANNEL_BOT_ALLOW.to_string(), "deny": "0"},
        ]);
        let made = self
            .req(Method::POST, &format!("/guilds/{guild_id}/channels"))
            .json(&json!({"name": name, "type": 0, "topic": topic, "permission_overwrites": overwrites}))
            .send()
            .await
            .map_err(|_| Error::Transient("Could not reach Discord".into()))?;
        let st = made.status().as_u16();
        if st == 403 {
            return Err(Error::Auth(format!(
                "The bot needs the Manage Channels permission to create #{name}. Add the bot again with every permission ticked, or create the channel yourself."
            )));
        }
        if st != 200 && st != 201 {
            return Err(Error::Storage(format!("Discord returned {st} creating the channel")));
        }
        let ch: Value = made.json().await.unwrap_or(Value::Null);
        Ok(json!({"id": ch.get("id"), "name": ch.get("name"), "created": true, "private": hidden_from_everyone(&ch, guild_id)}))
    }

    /// Up to 100 messages of a channel, newest first, older than `before`.
    /// `LinkGone` when the channel no longer exists.
    pub async fn message_page(&self, channel_id: &str, before: Option<&str>) -> Result<Vec<Value>> {
        let before = before.map(|b| format!("&before={b}")).unwrap_or_default();
        let resp = super::webhook::send(|| self.req(Method::GET, &format!("/channels/{channel_id}/messages?limit=100{before}"))).await?;
        match resp.status().as_u16() {
            200 => resp.json().await.map_err(|e| transport_err(e, "Discord answer")),
            404 => Err(Error::LinkGone("Its channel was deleted in Discord, so this link no longer works. Turn it off here and make a new one.".into())),
            401 | 403 => Err(Error::Auth("Your bot can't read the channel files are sent to".into())),
            s => Err(Error::Storage(format!("Discord returned {s} looking for files"))),
        }
    }

    pub async fn delete_channel(&self, channel_id: &str) -> Result<()> {
        let resp = self
            .req(Method::DELETE, &format!("/channels/{channel_id}"))
            .send()
            .await
            .map_err(|_| Error::Transient("Could not reach Discord".into()))?;
        match resp.status().as_u16() {
            200 | 204 | 404 => Ok(()),
            s => Err(Error::Storage(format!("Discord returned {s} deleting the link channel"))),
        }
    }

    pub async fn create_webhook(&self, channel_id: &str) -> Result<(String, String)> {
        let resp = self
            .req(Method::POST, &format!("/channels/{channel_id}/webhooks"))
            .json(&json!({"name": "SharD link"}))
            .send()
            .await
            .map_err(|_| Error::Transient("Could not reach Discord".into()))?;
        let s = resp.status().as_u16();
        if s == 403 {
            return Err(Error::Auth(
                "Your SharD bot needs the Manage Webhooks permission to make share links. Press Check for updates, then Re-add bot at the top of the window (nothing is lost).".into(),
            ));
        }
        if s != 200 && s != 201 {
            return Err(Error::Storage(format!("Discord returned {s} creating the link")));
        }
        let hook: Value = resp.json().await.unwrap_or(Value::Null);
        let id = match hook.get("id") {
            Some(Value::String(s)) => s.clone(),
            Some(v) => v.to_string(),
            None => String::new(),
        };
        Ok((id, util::as_str(hook.get("token")).to_string()))
    }

    pub async fn create_link_channel(&self, guild_id: &str) -> Result<String> {
        let name = format!("shard-link-{}", &util::new_id()[..8]);
        let ch = self.create_private_channel(guild_id, &name, "SharD share link (encrypted). Deleting this channel revokes the link.").await?;
        Ok(id_string(ch.get("id")))
    }
}

pub fn id_string(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// True if the channel denies View Channel to @everyone (role id = server id).
pub fn hidden_from_everyone(channel: &Value, guild_id: &str) -> bool {
    for ow in channel.get("permission_overwrites").and_then(|o| o.as_array()).cloned().unwrap_or_default() {
        if id_string(ow.get("id")) == guild_id && ow.get("type").and_then(|t| t.as_i64()).unwrap_or(0) == 0 {
            let deny = match ow.get("deny") {
                Some(Value::String(s)) => s.parse::<u64>().unwrap_or(0),
                Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
                _ => 0,
            };
            return deny & VIEW_CHANNEL != 0;
        }
    }
    false
}

pub type Shared = Arc<DiscordStorage>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_group_message_ids() {
        let api = "https://discord.com/api/v10";
        assert_eq!(route_of(&Method::GET, &format!("{api}/channels/1/messages/2"), api), "GET /channels/1/messages/:id");
        assert_eq!(route_of(&Method::POST, &format!("{api}/channels/1/messages?x=1"), api), "POST /channels/1/messages");
    }

    #[test]
    fn refs_and_names() {
        assert!(ref_parts("1:2").is_ok());
        assert!(ref_parts("1:x").is_err());
        assert!(is_piece_name(&piece_name()));
        assert!(!is_piece_name("shard-x.bin"));
        let ex = format!("https://cdn/x?ex={:x}&is=1", (util::now() as i64) + 3600);
        assert!((url_expiry(&ex) - util::now() - 3600.0).abs() < 5.0);
    }
}
