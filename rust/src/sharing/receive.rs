//! Receive links (shown to people as "QuickSharDs"): the reverse of a share link.
//! Someone opens the link in any browser and sends files in; they need no
//! SharD and see nothing that is already here.
//!
//! How it works:
//! - The owner's bot makes a private channel and a webhook, as for a share
//!   link. The webhook can only post into that channel.
//! - The link opens a static page (`web/send/`). Everything the page needs is
//!   after the `#`, which browsers never send to the server: the webhook and
//!   a public key made for this link. With a password, all of it is sealed.
//! - The page encrypts each file with its own random key, posts the pieces
//!   (`shard:send-piece:v1`), then a "list" naming them, sealed to the link's
//!   public key (`shard:send-list:v1`). Senders can't read each other's files,
//!   nor their own after sending.
//! - SharD looks for lists while it runs, decrypts, stores the file through
//!   the normal upload queue (this user's own keys) and deletes the messages.
//!
//! Everything about a link is in `index.db` (schema 3) and in the encrypted
//! #shard-index backup, so a new PC still gets what was sent.

use std::collections::{BTreeMap, HashSet};
use std::io::Write;
use std::num::NonZeroU32;
use std::path::Path;
use std::sync::{Arc, Mutex, RwLock, Weak};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use x25519_dalek::{PublicKey, StaticSecret};

use super::link_keys::{public_bytes, MIN_PASSWORD};
use super::{DAY, LINK_DAYS, LINK_RETRY, MIN_LINK_DAYS};
use crate::manifest::SharedBy;
use crate::crypto;
use crate::engine::with_retries;
use crate::error::{Error, Result};
use crate::index_db::IndexDb;
use crate::library::backup::RECEIVE_KEY;
use crate::library::{clean_filename, Library};
use crate::storage::discord::{id_string, DiscordSetup, Net};
use crate::storage::webhook::WebhookClient;
use crate::util::{self, b64u, unb64u};

/// What people see this feature called (the frontend has its own copy).
pub const NAME: &str = "QuickSharDs";
/// Where the page senders open is published (`web/send/`, GitHub Pages).
pub const PAGE: &str = "https://anasuryanalinkanth.github.io/SharD/send/";
/// The sender name on a list message. Pieces use another one, so the list can
/// be told apart without reading message contents.
pub const LIST_SENDER: &str = "SharD list";
pub const LIST_MAGIC: &[u8] = b"SHDS1";
pub const LIST_INFO: &[u8] = b"shard:send-list:v1";
pub const LINK_AAD: &[u8] = b"shard:send-link:v1";
/// PBKDF2-SHA256, because every browser has it built in.
pub const PASSWORD_ROUNDS: u32 = 600_000;
pub const POLL_SECONDS: u64 = 60;
const MAX_LIST_BYTES: usize = 4 * 1024 * 1024;
const MAX_PIECES: u64 = 100_000;
const MAX_PIECE: u64 = 25 * 1024 * 1024;
const MAX_OPEN: usize = 50;
const MAX_ITEMS_SHOWN: usize = 100;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReceiveLink {
    pub id: String,
    pub title: String,
    pub folder_id: String,
    pub channel_id: String,
    pub webhook_id: String,
    pub webhook_token: String,
    /// X25519 private key of this link, base64
    pub private_key: String,
    pub link: String,
    pub has_password: bool,
    /// all files together; 0 = no limit
    pub max_bytes: u64,
    pub created_at: f64,
    pub expires_at: f64,
    /// turned off, but its channel is not deleted yet
    #[serde(default)]
    pub closing: bool,
}

/// One file someone sent (or tried to).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ReceivedItem {
    pub message_id: String,
    pub name: String,
    pub size: u64,
    pub sender: String,
    pub received_at: f64,
    /// the stored file; empty when it was refused
    pub file_id: String,
    /// why it was refused; empty when it was stored
    pub problem: String,
}

// --- the database ------------------------------------------------------------------

const COLS: &str = "id, title, folder_id, channel_id, webhook_id, webhook_token, private_key, link, has_password, max_bytes, created_at, expires_at, closing";

fn put(c: &Connection, l: &ReceiveLink) -> Result<()> {
    c.execute(
        &format!(
            "INSERT INTO receive_links ({COLS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)
             ON CONFLICT(id) DO UPDATE SET folder_id=excluded.folder_id, closing=excluded.closing"
        ),
        params![
            l.id,
            l.title,
            l.folder_id,
            l.channel_id,
            l.webhook_id,
            l.webhook_token,
            l.private_key,
            l.link,
            l.has_password,
            l.max_bytes as i64,
            l.created_at,
            l.expires_at,
            l.closing
        ],
    )?;
    Ok(())
}

fn load(c: &Connection) -> Result<Vec<ReceiveLink>> {
    let mut stmt = c.prepare(&format!("SELECT {COLS} FROM receive_links ORDER BY created_at DESC, id"))?;
    let rows = stmt.query_map([], |r| {
        Ok(ReceiveLink {
            id: r.get(0)?,
            title: r.get(1)?,
            folder_id: r.get(2)?,
            channel_id: r.get(3)?,
            webhook_id: r.get(4)?,
            webhook_token: r.get(5)?,
            private_key: r.get(6)?,
            link: r.get(7)?,
            has_password: r.get(8)?,
            max_bytes: r.get::<_, i64>(9)?.max(0) as u64,
            created_at: r.get(10)?,
            expires_at: r.get(11)?,
            closing: r.get(12)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn items(c: &Connection, link_id: &str) -> Result<Vec<ReceivedItem>> {
    let mut stmt = c.prepare(
        "SELECT message_id, name, size, sender, received_at, file_id, problem FROM receive_items WHERE link_id = ?1 ORDER BY received_at DESC, message_id DESC LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![link_id, MAX_ITEMS_SHOWN as i64], |r| {
        Ok(ReceivedItem {
            message_id: r.get(0)?,
            name: r.get(1)?,
            size: r.get::<_, i64>(2)?.max(0) as u64,
            sender: r.get(3)?,
            received_at: r.get(4)?,
            file_id: r.get(5)?,
            problem: r.get(6)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// `(files stored, their bytes)`.
fn totals(c: &Connection, link_id: &str) -> Result<(u64, u64)> {
    let (n, b): (i64, i64) = c.query_row("SELECT count(*), coalesce(sum(size), 0) FROM receive_items WHERE link_id = ?1 AND problem = ''", params![link_id], |r| {
        Ok((r.get(0)?, r.get(1)?))
    })?;
    Ok((n as u64, b as u64))
}

/// The links, for the #shard-index backup.
pub struct ReceiveStore(Option<Arc<IndexDb>>);

impl ReceiveStore {
    fn db(&self) -> Result<&Arc<IndexDb>> {
        self.0.as_ref().ok_or_else(|| Error::User(format!("{NAME} needs the file index database, which didn't open this time. Restart SharD and try again.")))
    }

    pub fn list(&self) -> Vec<ReceiveLink> {
        let Some(db) = &self.0 else { return vec![] };
        db.with(load).unwrap_or_else(|e| {
            crate::log_warn!("Could not read the receive links: {e}");
            vec![]
        })
    }

    pub fn get(&self, id: &str) -> Result<ReceiveLink> {
        self.db()?.with(load)?.into_iter().find(|l| l.id == id).ok_or_else(|| Error::NotFound(id.into()))
    }

    fn put(&self, l: &ReceiveLink) -> Result<()> {
        self.db()?.transaction(|tx| put(tx, l))
    }

    pub fn export_value(&self) -> Value {
        json!(self.list().into_iter().map(|l| (l.id.clone(), json!(l))).collect::<BTreeMap<_, _>>())
    }

    /// Add links from a backup that aren't here yet.
    pub fn merge(&self, v: &Value) -> usize {
        let (Some(db), Some(m)) = (&self.0, v.as_object()) else { return 0 };
        let links: Vec<ReceiveLink> =
            m.values().filter_map(|x| serde_json::from_value::<ReceiveLink>(x.clone()).ok()).filter(|l| util::is_id(&l.id) && util::is_snowflake(&l.channel_id)).collect();
        db.transaction(|tx| {
            let have: HashSet<String> = load(tx)?.into_iter().map(|l| l.id).collect();
            let mut n = 0;
            for l in links.iter().filter(|l| !have.contains(&l.id)) {
                put(tx, l)?;
                n += 1;
            }
            Ok(n)
        })
        .unwrap_or_else(|e| {
            crate::log_warn!("Could not bring back the receive links: {e}");
            0
        })
    }
}

// --- the link and the list ------------------------------------------------------------

/// The part after `#`: `1.<json>`, or `1p.<salt, nonce, sealed json>` with a password.
fn fragment(info: &Value, password: Option<&str>) -> String {
    let body = serde_json::to_vec(info).unwrap();
    let Some(pw) = password else { return format!("1.{}", b64u(&body)) };
    let salt = util::random_bytes::<16>();
    let sealed = crypto::seal_with(&crypto::aes(&password_key(pw, &salt)), &body, LINK_AAD);
    format!("1p.{}", b64u(&[salt.as_slice(), &sealed].concat()))
}

fn password_key(password: &str, salt: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    ring::pbkdf2::derive(ring::pbkdf2::PBKDF2_HMAC_SHA256, NonZeroU32::new(PASSWORD_ROUNDS).unwrap(), salt, password.as_bytes(), &mut out);
    out
}

/// What a sender's page says about one file.
#[derive(Debug, PartialEq)]
struct FileList {
    key: Vec<u8>,
    name: String,
    sender: String,
    size: u64,
    piece: u64,
    pieces: Vec<String>,
}

fn list_key(private: &StaticSecret, eph: &[u8; 32], recipient: &[u8; 32]) -> [u8; 32] {
    let shared = private.diffie_hellman(&PublicKey::from(*eph));
    crypto::hkdf32(shared.as_bytes(), LIST_INFO, Some(&[eph.as_slice(), recipient].concat()))
}

/// Everything in it comes from a stranger, so every field is checked.
fn open_list(private: &StaticSecret, blob: &[u8]) -> std::result::Result<FileList, &'static str> {
    const BAD: &str = "it arrived damaged";
    let raw = blob.strip_prefix(LIST_MAGIC).filter(|r| r.len() > 32 && blob.len() <= MAX_LIST_BYTES).ok_or(BAD)?;
    let eph: [u8; 32] = raw[..32].try_into().unwrap();
    let me = public_bytes(private);
    let body = crypto::open_with(&crypto::aes(&list_key(private, &eph, &me)), &raw[32..], &me).ok_or(BAD)?;
    let v: Value = serde_json::from_slice(&body).map_err(|_| BAD)?;
    if v["v"] != 1 {
        return Err("it was sent with a newer version of the page. Update SharD and ask for it again");
    }
    let text = |k: &str, max: usize| -> String { util::as_str(v.get(k)).chars().filter(|c| !c.is_control()).take(max).collect() };
    let key = unb64u(util::as_str(v.get("key"))).map_err(|_| BAD)?;
    let (size, piece) = (v["size"].as_u64().ok_or(BAD)?, v["piece"].as_u64().ok_or(BAD)?);
    let pieces: Vec<String> = v["pieces"].as_array().ok_or(BAD)?.iter().map(|p| util::as_str(Some(p)).to_string()).collect();
    let unique: HashSet<&String> = pieces.iter().collect();
    if key.len() != 32
        || !(1..=MAX_PIECE).contains(&piece)
        || size.div_ceil(piece) != pieces.len() as u64
        || pieces.len() as u64 > MAX_PIECES
        || unique.len() != pieces.len()
        || !pieces.iter().all(|p| util::is_snowflake(p))
    {
        return Err(BAD);
    }
    Ok(FileList { key, name: clean_filename(&text("name", 255)), sender: SharedBy::typed(util::as_str(v.get("from"))).name, size, piece, pieces })
}

pub fn piece_aad(index: usize, count: usize) -> Vec<u8> {
    format!("shard:send-piece:v1|{index}|{count}").into_bytes()
}

/// When Discord got a message (its id holds the time).
fn sent_at(message_id: &str) -> f64 {
    let id: u64 = message_id.parse().unwrap_or(0);
    ((id >> 22) + 1_420_070_400_000) as f64 / 1000.0
}

/// `Photo.jpg`, `Photo (2).jpg`, … A file with a name that is already in the
/// folder would become a new version of that file; what other people send must
/// never replace anything.
fn free_name(name: &str, taken: &HashSet<String>) -> String {
    if !taken.contains(&util::fold(name)) {
        return name.to_string();
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => name.split_at(i),
        _ => (name, ""),
    };
    (2..).map(|n| format!("{stem} ({n}){ext}")).find(|n| !taken.contains(&util::fold(n))).unwrap()
}

// --- the service ----------------------------------------------------------------------

#[derive(Default)]
struct Status {
    /// the file coming in now: (link id, name, size, bytes done)
    now: Option<(String, String, u64, u64)>,
    checked_at: f64,
    /// link id -> why the last check didn't finish
    problems: BTreeMap<String, String>,
}

/// Clears "coming in now" however the download ends.
struct Coming<'a>(&'a Mutex<Status>);
impl Drop for Coming<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap().now = None;
    }
}

pub struct Receiving {
    library: Weak<Library>,
    net: Net,
    pub store: Arc<ReceiveStore>,
    /// one check, create or turn-off at a time
    busy: tokio::sync::Mutex<()>,
    status: Mutex<Status>,
    stop: tokio::sync::Notify,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// Tests move the clock forward (expiry).
    pub clock_offset: Mutex<f64>,
    /// Tests point links elsewhere.
    pub page: RwLock<String>,
}

impl Receiving {
    pub fn new(library: Weak<Library>, net: Net, db: Option<Arc<IndexDb>>) -> Receiving {
        Receiving {
            library,
            net,
            store: Arc::new(ReceiveStore(db)),
            busy: Default::default(),
            status: Default::default(),
            stop: Default::default(),
            task: Default::default(),
            clock_offset: Mutex::new(0.0),
            page: RwLock::new(PAGE.into()),
        }
    }

    fn now(&self) -> f64 {
        util::now() + *self.clock_offset.lock().unwrap()
    }

    fn lib(&self) -> Result<Arc<Library>> {
        self.library.upgrade().ok_or(Error::Stopping)
    }

    fn host(&self) -> Result<(DiscordSetup, String)> {
        let cfg = crate::config::UserConfig::load(&self.lib()?.root.join("config.json"));
        if !cfg.has_bot() {
            return Err(Error::User(format!("{NAME} needs your Discord bot. Connect it in Settings first.")));
        }
        Ok((DiscordSetup::new(&self.net, &cfg.discord_bot_token), cfg.discord_guild_id))
    }

    /// Look for new files once a minute. Without open links this asks nothing.
    pub fn start(self: &Arc<Self>) {
        let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
        let me = Arc::downgrade(self);
        let task = rt.spawn(async move {
            loop {
                let Some(r) = me.upgrade() else { return };
                let _ = r.check().await;
                if tokio::time::timeout(std::time::Duration::from_secs(POLL_SECONDS), r.stop.notified()).await.is_ok() {
                    return;
                }
            }
        });
        if let Some(old) = self.task.lock().unwrap().replace(task) {
            old.abort();
        }
    }

    /// Stops right away: a file half way is fetched again next time.
    pub fn stop(&self) {
        self.stop.notify_waiters();
        if let Some(t) = self.task.lock().unwrap().take() {
            t.abort();
        }
    }

    pub fn list(&self) -> Result<Value> {
        let st = self.status.lock().unwrap();
        let lib = self.lib()?;
        let mut out = Vec::new();
        for l in self.store.list().into_iter().filter(|l| !l.closing) {
            let (items, (count, bytes)) = self.store.db()?.with(|c| Ok((items(c, &l.id)?, totals(c, &l.id)?)))?;
            let now = st.now.as_ref().filter(|n| n.0 == l.id).map(|n| json!({"name": n.1, "size": n.2, "done": n.3}));
            out.push(json!({
                "id": l.id, "title": l.title, "link": l.link, "folder_id": l.folder_id, "folder": lib.folders.path_of(&l.folder_id),
                "has_password": l.has_password, "max_bytes": l.max_bytes, "created_at": l.created_at, "expires_at": l.expires_at,
                "count": count, "bytes": bytes, "items": items, "receiving": now, "problem": st.problems.get(&l.id),
            }));
        }
        Ok(json!({"links": out, "checked_at": st.checked_at}))
    }

    /// Make a link. Files land in `folder_id`, or in a folder named after it.
    pub async fn create(&self, title: &str, folder_id: Option<&str>, days: i64, password: Option<&str>, max_bytes: u64) -> Result<Value> {
        let title: String = title.trim().chars().filter(|c| !c.is_control()).take(80).collect();
        if title.is_empty() {
            return Err(Error::User("Give it a name first".into()));
        }
        if !(MIN_LINK_DAYS..=LINK_DAYS).contains(&days) {
            return Err(Error::User(format!("A link can last {MIN_LINK_DAYS} to {LINK_DAYS} days")));
        }
        if password.is_some_and(|p| p.chars().count() < MIN_PASSWORD) {
            return Err(Error::User(format!("Use a password of at least {MIN_PASSWORD} characters")));
        }
        self.store.db()?;
        let lib = self.lib()?;
        let _g = self.busy.lock().await;
        if self.store.list().len() >= MAX_OPEN {
            return Err(Error::User(format!("You have {MAX_OPEN} of these open already. Turn one off first.")));
        }
        let (host, guild) = self.host()?;
        if let Some(f) = folder_id {
            lib.check_upload_folder(f)?;
        }
        let id = util::new_id();
        let ch = host
            .create_private_channel(&guild, &format!("shard-receive-{}", &id[..8]), "Files sent to you, encrypted, until SharD collects them. Deleting this channel turns the link off.")
            .await?;
        let private = StaticSecret::from(util::random_bytes::<32>());
        let created = self.now();
        let mut l = ReceiveLink {
            id: id.clone(),
            title,
            folder_id: String::new(),
            channel_id: id_string(ch.get("id")),
            webhook_id: String::new(),
            webhook_token: String::new(),
            private_key: util::b64(&private.to_bytes()),
            link: String::new(),
            has_password: password.is_some(),
            max_bytes: max_bytes.min(i64::MAX as u64),
            created_at: created,
            expires_at: created + days as f64 * DAY,
            closing: false,
        };
        let made: Result<()> = async {
            (l.webhook_id, l.webhook_token) = host.create_webhook(&l.channel_id).await?;
            l.folder_id = match folder_id {
                Some(f) => f.to_string(),
                None => lib.folder_path("", &[l.title.clone()]).await?,
            };
            let info = json!({
                "h": l.webhook_id, "t": l.webhook_token, "k": b64u(&public_bytes(&private)), "n": l.title,
                "f": lib.owner_name.read().unwrap().clone(), "x": l.expires_at.floor() as i64, "m": l.max_bytes,
            });
            l.link = format!("{}#{}", self.page.read().unwrap(), fragment(&info, password));
            self.store.put(&l)
        }
        .await;
        if let Err(e) = made {
            if let Err(e2) = host.delete_channel(&l.channel_id).await {
                crate::log_warn!("Could not delete an unfinished receive channel: {e2}");
                l.closing = true; // the next check deletes it
                let _ = self.store.put(&l);
            }
            return Err(e);
        }
        lib.backup_table(RECEIVE_KEY).await;
        lib.record(
            "receive_created",
            &format!("Opened {NAME} {} for files from other people, until {}", util::quoted(&l.title), util::short_date(l.expires_at)),
            json!({"receive_id": id, "protection": if l.has_password { "password" } else { "plain" }, "expires_at": l.expires_at}),
        );
        drop(_g);
        self.one(&id)
    }

    fn one(&self, id: &str) -> Result<Value> {
        self.list()?["links"].as_array().and_then(|a| a.iter().find(|l| l["id"] == id).cloned()).ok_or_else(|| Error::NotFound(id.into()))
    }

    /// Turn a link off. Files already sent are collected first; if some can't
    /// be, it stays open unless `force`.
    pub async fn close(&self, id: &str, force: bool) -> Result<()> {
        let _g = self.busy.lock().await;
        let l = self.store.get(id)?;
        let left = match self.collect(&l).await {
            Err(Error::LinkGone(_)) => None, // its channel was deleted in Discord
            Err(e) => Some(e),
            Ok(()) => None,
        };
        if let Some(e) = left.filter(|_| !force) {
            return Err(Error::User(format!("Some files that were sent are not collected yet: {e}")));
        }
        self.finish(l, false).await
    }

    /// Webhook first (the link stops working), then the channel, then the row.
    async fn finish(&self, mut l: ReceiveLink, expired: bool) -> Result<()> {
        let (host, _) = self.host()?;
        if !l.closing {
            let hook = WebhookClient::new(&self.net, &l.webhook_id, &l.webhook_token)?;
            with_retries(LINK_RETRY, || hook.delete_webhook()).await?;
            l.closing = true;
            self.store.put(&l)?;
            let q = util::quoted(&l.title);
            let text = if expired { format!("{NAME} {q} reached its last day and was turned off") } else { format!("Turned off {NAME} {q}") };
            self.lib()?.record("receive_closed", &text, json!({"receive_id": l.id}));
        }
        if let Err(e) = host.delete_channel(&l.channel_id).await {
            crate::log_warn!("Could not delete receive channel {} yet: {e}", l.channel_id);
            return Ok(()); // the link is off; the next check tries again
        }
        self.store.db()?.with(|c| Ok(c.execute("DELETE FROM receive_links WHERE id = ?1", params![l.id])?))?;
        self.status.lock().unwrap().problems.remove(&l.id);
        self.lib()?.backup_table(RECEIVE_KEY).await;
        Ok(())
    }

    /// Collect what was sent and turn off links past their last day. When a
    /// check is already running this does nothing.
    pub async fn check(&self) -> Result<()> {
        let Ok(_g) = self.busy.try_lock() else { return Ok(()) };
        let links = self.store.list();
        if links.is_empty() || self.lib()?.key_change.running() {
            return Ok(());
        }
        for l in links {
            let id = l.id.clone();
            let r = if l.closing {
                self.finish(l, false).await
            } else {
                match self.collect(&l).await {
                    // sent in time but fetched after the last day still counts
                    Ok(()) if l.expires_at <= self.now() => self.finish(l, true).await,
                    r => r,
                }
            };
            let mut st = self.status.lock().unwrap();
            match r {
                Ok(()) => {
                    st.problems.remove(&id);
                }
                Err(e) => {
                    crate::log_warn!("Checking receive link {id}: {e}");
                    st.problems.insert(id, e.to_string());
                }
            }
        }
        self.status.lock().unwrap().checked_at = self.now();
        Ok(())
    }

    /// Fetch every complete file that is waiting. A file that can't be fetched
    /// right now doesn't hold up the others; it is tried again next time.
    async fn collect(&self, l: &ReceiveLink) -> Result<()> {
        let (host, _) = self.host()?;
        let mut lists: Vec<u64> = Vec::new();
        let mut before: Option<String> = None;
        loop {
            let page = with_retries(LINK_RETRY, || host.message_page(&l.channel_id, before.as_deref())).await?;
            for m in &page {
                if id_string(m.get("webhook_id")) == l.webhook_id && util::as_str(m.get("author").and_then(|a| a.get("username"))) == LIST_SENDER {
                    lists.extend(id_string(m.get("id")).parse::<u64>());
                }
            }
            if page.len() < 100 {
                break;
            }
            before = page.last().map(|m| id_string(m.get("id")));
        }
        lists.sort_unstable();
        let hook = WebhookClient::new(&self.net, &l.webhook_id, &l.webhook_token)?;
        let mut problem = None;
        for mid in lists {
            match self.collect_file(l, &hook, &mid.to_string()).await {
                Ok(()) => {}
                Err(Error::Stopping) => return Err(Error::Stopping),
                Err(e) => problem = problem.or(Some(e)),
            }
        }
        problem.map_or(Ok(()), Err)
    }

    async fn collect_file(&self, l: &ReceiveLink, hook: &WebhookClient, mid: &str) -> Result<()> {
        let lib = self.lib()?;
        let db = self.store.db()?;
        let blob = match with_retries(LINK_RETRY, || hook.get_piece(mid)).await {
            Err(Error::LinkGone(_) | Error::ObjectNotFound(_)) => {
                return Err(Error::User("The link was turned off in Discord before this file could be collected".into()));
            }
            r => r?,
        };
        let raw: [u8; 32] = util::unb64(&l.private_key)?.try_into().map_err(|_| Error::Invalid("This link's key is damaged".into()))?;
        let list = open_list(&StaticSecret::from(raw), &blob);
        // the page posts a list again when it didn't hear back; both have the same key
        let send_id = list.as_ref().map(|f| util::sha256_hex(&f.key)).unwrap_or_default();
        let done: bool = db.with(|c| {
            let sql = "SELECT 1 FROM receive_items WHERE link_id = ?1 AND (message_id = ?2 OR (send_id = ?3 AND send_id <> ''))";
            Ok(c.query_row(sql, params![l.id, mid, send_id], |_| Ok(())).optional()?.is_some())
        })?;
        if !done {
            let (_, have) = db.with(|c| totals(c, &l.id))?;
            let (name, sender, size) = list.as_ref().map(|f| (f.name.clone(), f.sender.clone(), f.size)).unwrap_or(("a file".into(), String::new(), 0));
            let refused = match &list {
                Err(why) => Some(why.to_string()),
                Ok(_) if sent_at(mid) > l.expires_at => Some("it was sent after the last day".into()),
                Ok(f) if l.max_bytes > 0 && have.saturating_add(f.size) > l.max_bytes => Some(format!("it goes over the limit of {}", util::human_size(l.max_bytes as f64))),
                Ok(_) => None,
            };
            let stored = match (refused, &list) {
                (None, Ok(f)) => self.store_file(&lib, l, hook, f).await?,
                (why, _) => Err(why.unwrap_or_default()),
            };
            let by = if sender.is_empty() { String::new() } else { format!(" from {sender}") };
            let (name, file_id, problem) = match stored {
                Ok((name, file_id)) => {
                    lib.record("received", &format!("Received {}{by} ({}) through {NAME} {}", util::quoted(&name), util::human_size(size as f64), util::quoted(&l.title)), json!({"receive_id": l.id, "files": [file_id]}));
                    (name, file_id, String::new())
                }
                Err(why) => {
                    lib.record("receive_refused", &format!("Didn't take {}{by} through {NAME} {}: {why}", util::quoted(&name), util::quoted(&l.title)), json!({"receive_id": l.id}));
                    (name, String::new(), why)
                }
            };
            db.with(|c| {
                Ok(c.execute(
                    "INSERT INTO receive_items (link_id, message_id, name, size, sender, received_at, file_id, problem, send_id) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                    params![l.id, mid, name, size.min(i64::MAX as u64) as i64, sender, self.now(), file_id, problem, send_id],
                )?)
            })?;
        }
        // the list goes last, so an interrupted clean-up finds the pieces again
        for p in list.iter().flat_map(|f| &f.pieces) {
            with_retries(LINK_RETRY, || hook.delete_message(p)).await?;
        }
        with_retries(LINK_RETRY, || hook.delete_message(mid)).await
    }

    /// Download, check and decrypt one file, then queue it as a normal upload.
    /// `Ok(Err(why))` when it can never work.
    async fn store_file(&self, lib: &Arc<Library>, l: &ReceiveLink, hook: &WebhookClient, f: &FileList) -> Result<std::result::Result<(String, String), String>> {
        lib.check_disk_space(f.size)?;
        self.status.lock().unwrap().now = Some((l.id.clone(), f.name.clone(), f.size, 0));
        let _coming = Coming(&self.status);
        let (job_id, path) = lib.transfers.new_upload_path();
        match self.download(hook, f, &path).await {
            Ok(Ok(())) => {}
            other => {
                let _ = std::fs::remove_file(&path);
                return other.map(|r| r.map(|_| Default::default()));
            }
        }
        let folder = self.folder_for(lib, l).await?;
        let mut taken = lib.transfers.pending_names(&folder);
        taken.extend(
            lib.store()
                .select(&crate::manifest::FileFilter::current())
                .into_iter()
                .filter(|(_, s)| lib.folders.resolve(&s.manifest.folder_id) == folder)
                .map(|(_, s)| util::fold(&s.manifest.original_filename)),
        );
        let name = free_name(&f.name, &taken);
        let job = lib.transfers.upload_from(&job_id, &path, &name, f.size, &folder, "receive", Some(SharedBy::typed(&f.sender)))?;
        Ok(Ok((name, util::as_str(job.get("file_id")).to_string())))
    }

    async fn download(&self, hook: &WebhookClient, f: &FileList, path: &Path) -> Result<std::result::Result<(), String>> {
        let damaged = || Ok(Err("it arrived damaged".to_string()));
        let cipher = crypto::aes(&f.key);
        let mut out = std::fs::File::create(path)?;
        for (i, p) in f.pieces.iter().enumerate() {
            let blob = match with_retries(LINK_RETRY, || hook.get_piece(p)).await {
                Err(Error::LinkGone(_) | Error::ObjectNotFound(_)) => return Ok(Err("part of it is missing".into())),
                r => r?,
            };
            let want = if i + 1 == f.pieces.len() { f.size - f.piece * i as u64 } else { f.piece };
            match crypto::open_with(&cipher, &blob, &piece_aad(i, f.pieces.len())) {
                Some(data) if data.len() as u64 == want => util::blocking(|| out.write_all(&data))?,
                _ => return damaged(),
            }
            if let Some(n) = &mut self.status.lock().unwrap().now {
                n.3 += want;
            }
        }
        util::blocking(|| out.sync_all())?;
        Ok(Ok(()))
    }

    /// The link's folder, made again when it was deleted meanwhile.
    async fn folder_for(&self, lib: &Arc<Library>, l: &ReceiveLink) -> Result<String> {
        let now = self.store.get(&l.id)?.folder_id;
        if lib.check_upload_folder(&now).is_ok() {
            return Ok(now);
        }
        let folder_id = lib.folder_path("", &[l.title.clone()]).await?;
        self.store.put(&ReceiveLink { folder_id: folder_id.clone(), ..l.clone() })?;
        lib.backup_table(RECEIVE_KEY).await;
        Ok(folder_id)
    }
}

/// Seal a list the way the page does (for tests).
pub fn seal_list(recipient: &[u8; 32], list: &Map<String, Value>) -> Vec<u8> {
    let eph = StaticSecret::from(util::random_bytes::<32>());
    let eph_pub = public_bytes(&eph);
    let shared = eph.diffie_hellman(&PublicKey::from(*recipient));
    let key = crypto::hkdf32(shared.as_bytes(), LIST_INFO, Some(&[eph_pub.as_slice(), recipient].concat()));
    [LIST_MAGIC, &eph_pub, &crypto::seal_with(&crypto::aes(&key), &serde_json::to_vec(list).unwrap(), recipient)].concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(v: Value) -> Map<String, Value> {
        let mut m = json!({"v": 1, "key": b64u(&[7; 32]), "name": "a.txt", "from": "Bo", "size": 25, "piece": 10, "pieces": ["1", "2", "3"]}).as_object().unwrap().clone();
        m.extend(v.as_object().unwrap().clone());
        m
    }

    #[test]
    fn lists_open_only_with_the_links_key_and_are_checked() {
        let me = StaticSecret::from([9u8; 32]);
        let open = |v: Value| open_list(&me, &seal_list(&public_bytes(&me), &list(v)));
        let ok = open(json!({"name": "../../evil\\x\u{202e}.txt", "from": "Bo\n\u{0}"})).unwrap();
        assert!(!ok.name.contains(['/', '\\']) && ok.sender == "Bo" && ok.pieces.len() == 3);
        for bad in [
            json!({"size": 31}),
            json!({"size": 20}),
            json!({"size": -1}),
            json!({"piece": 0}),
            json!({"piece": 1u64 << 40, "pieces": ["1"]}),
            json!({"pieces": ["1", "1", "2"]}),
            json!({"pieces": ["1", "2", "../3"]}),
            json!({"key": "AAAA"}),
            json!({"v": 2}),
        ] {
            assert!(open(bad.clone()).is_err(), "{bad}");
        }
        let blob = seal_list(&public_bytes(&me), &list(json!({})));
        assert!(open_list(&StaticSecret::from([8u8; 32]), &blob).is_err());
        assert!(open_list(&me, &blob[..blob.len() - 1]).is_err());
        assert!(open_list(&me, b"SHDS1").is_err());
    }

    #[test]
    fn names_never_collide() {
        let taken: HashSet<String> = ["a.jpg", "a (2).jpg", "noext"].iter().map(|s| util::fold(s)).collect();
        assert_eq!(free_name("A.jpg", &taken), "A (3).jpg");
        assert_eq!(free_name("noext", &taken), "noext (2)");
        assert_eq!(free_name("b.jpg", &taken), "b.jpg");
    }

    #[test]
    fn message_ids_hold_their_time() {
        assert_eq!(sent_at("175928847299117063").floor(), 1_462_015_105.0); // the example in Discord's docs
    }

    #[test]
    fn a_password_hides_the_whole_link() {
        let info = json!({"t": "webhook-token"});
        let open = unb64u(fragment(&info, None).strip_prefix("1.").unwrap()).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&open).unwrap(), info);
        let raw = unb64u(fragment(&info, Some("correct horse")).strip_prefix("1p.").unwrap()).unwrap();
        assert!(crypto::open_with(&crypto::aes(&password_key("wrong horse", &raw[..16])), &raw[16..], LINK_AAD).is_none());
        let got = crypto::open_with(&crypto::aes(&password_key("correct horse", &raw[..16])), &raw[16..], LINK_AAD).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&got).unwrap(), info);
    }
}
