//! Share links (same format as the Python build, so links work between the
//! two): the owner's bot makes a private channel and a webhook; each piece is
//! re-encrypted with a fresh link key and posted through the webhook; a
//! sealed bundle lists the files. The link is
//! `shard://link/<webhook id>/<webhook token>/<bundle id>#<key>`.
//! Everyone with the link has its key and can edit what the webhook posted, so
//! the key itself vouches for the bundle (see `seal_key`).
//! Recipients preview pieces and "Add to my SharD" through their own storage.

pub mod link_keys;
pub mod receive;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

use bytes::Bytes;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::crypto::{self, FileCipher, MasterKey, KEY_BYTES, NONCE_BYTES};
use crate::engine::reconstruction::reconstruct_file;
use crate::engine::streaming::RangeReader;
use crate::engine::{cipher_for, read_chunk, with_retries, RetryPolicy};
use crate::error::{Error, Result};
use crate::library::thumbnails::ThumbnailCache;
use crate::library::{clean_filename, guess_mime, Library};
use crate::manifest::{ChunkEntry, Manifest, SharedBy, ENCRYPTION_AES_GCM};
use crate::storage::discord::{DiscordSetup, Net};
use crate::storage::webhook::{valid_token, WebhookClient};
use crate::util::{self, b64u, unb64u};
use link_keys::{fingerprint, kind_of, lock_for_person, lock_with_password, my_id, parse_id, unlock};

pub const LINK_DAYS: i64 = 30;
pub const MIN_LINK_DAYS: i64 = 1;
pub const DAY: f64 = 86_400.0;
pub const BUNDLE_MAGIC: &[u8] = b"SHDL1";
pub const BUNDLE_AAD: &[u8] = b"shard:link:v1";
pub const MAX_BUNDLE_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_LINK_FILES: usize = 1000;
pub const MAX_LINK_THUMBS: usize = 150;
pub const BUNDLE_BUDGET: usize = 6 * 1024 * 1024;
const BUNDLE_CACHE_SECONDS: f64 = 60.0;
pub const LINK_RETRY: RetryPolicy = RetryPolicy { attempts: 4, base_delay: 0.5, max_delay: 4.0 };

pub fn make_link(hook_id: &str, token: &str, bundle_id: &str, fragment: &str) -> String {
    format!("shard://link/{hook_id}/{token}/{bundle_id}#{fragment}")
}

/// `(webhook id, webhook token, bundle message id, part after #)`.
pub fn parse_link_parts(text: &str) -> Result<(String, String, String, String)> {
    let bad = || Error::User("That isn't a SharD link. It starts with shard://link/".into());
    let t = text.trim().trim_matches(|c| c == '<' || c == '>').trim();
    let rest = t.strip_prefix("shard://link/").ok_or_else(bad)?;
    let (path, frag) = rest.split_once('#').ok_or_else(bad)?;
    let parts: Vec<&str> = path.split('/').collect();
    if parts.len() != 3 || !util::is_snowflake(parts[0]) || !valid_token(parts[1]) || !util::is_snowflake(parts[2]) {
        return Err(bad());
    }
    let b64ok = |s: &str| s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-');
    let frag_ok = (frag.len() == 43 && b64ok(frag))
        || ((frag.starts_with("p.") || frag.starts_with("r.")) && (100..=130).contains(&(frag.len() - 2)) && b64ok(&frag[2..]));
    if !frag_ok {
        return Err(bad());
    }
    Ok((parts[0].into(), parts[1].into(), parts[2].into(), frag.into()))
}

/// For a link whose key is in plain form.
pub fn parse_link(text: &str) -> Result<(String, String, String, Vec<u8>)> {
    let (h, t, b, f) = parse_link_parts(text)?;
    if kind_of(&f) != "plain" {
        return Err(Error::User("This link is locked".into()));
    }
    let key = unb64u(&f)?;
    if key.len() != KEY_BYTES {
        return Err(Error::User("That SharD link is incomplete".into()));
    }
    Ok((h, t, b, key))
}

/// Keys that vouch for their bundle start with this many zero bits. A link made
/// before 0.14 has a random key, which looks like that once in a million.
const SEAL_BITS: u32 = 20;
const SEAL_CONTEXT: &[u8] = b"shard:link-seal:v1";

fn vouches(key: &[u8]) -> bool {
    key.len() == KEY_BYTES && u32::from_be_bytes([key[0], key[1], key[2], key[3]]).leading_zeros() >= SEAL_BITS
}

/// Everything in the bundle except its seal and the message ids, which are
/// only known once the pieces are posted (pieces are checked by SHA-256).
fn seal_digest(bundle: &Map<String, Value>) -> [u8; 32] {
    let mut b = bundle.clone();
    b.shift_remove("seal");
    for f in b.get_mut("files").and_then(|f| f.as_array_mut()).into_iter().flatten() {
        for c in f.get_mut("chunks").and_then(|c| c.as_array_mut()).into_iter().flatten() {
            if let Some(c) = c.as_object_mut() {
                c.shift_remove("message_id");
            }
        }
    }
    Sha256::digest(Value::Object(b).to_string().as_bytes()).into()
}

fn sealed_key(seed: &[u8], digest: &[u8; 32]) -> [u8; KEY_BYTES] {
    Sha256::new().chain_update(SEAL_CONTEXT).chain_update(seed).chain_update(digest).finalize().into()
}

/// The key for a link to `bundle`, and the `seal` to put in it. The key is a
/// hash of the bundle and a secret seed: whoever has the link can check that
/// the bundle is the owner's, and can't make another one that fits. Links keep
/// their form, so older versions open them too.
pub fn seal_key(bundle: &Map<String, Value>) -> ([u8; KEY_BYTES], String) {
    let digest = seal_digest(bundle);
    let mut seed = util::random_bytes::<40>();
    for n in 0u64.. {
        seed[32..].copy_from_slice(&n.to_be_bytes());
        let key = sealed_key(&seed, &digest);
        if vouches(&key) {
            return (key, b64u(&seed));
        }
    }
    unreachable!("one key in a million fits")
}

pub fn seal_bundle(key: &[u8], bundle: &Value) -> Vec<u8> {
    let body = serde_json::to_vec(bundle).unwrap();
    [BUNDLE_MAGIC, &crypto::seal_with(&crypto::aes(key), &body, BUNDLE_AAD)].concat()
}

pub fn open_bundle(key: &[u8], blob: &[u8]) -> Result<Map<String, Value>> {
    if !blob.starts_with(BUNDLE_MAGIC) || blob.len() > MAX_BUNDLE_BYTES {
        return Err(Error::User("This link doesn't point to a SharD file".into()));
    }
    let body = &blob[BUNDLE_MAGIC.len()..];
    let data = crypto::open_with(&crypto::aes(key), body, BUNDLE_AAD)
        .ok_or_else(|| Error::User("This link's key doesn't match (it may have been copied incompletely)".into()))?;
    let mut bundle = match serde_json::from_slice::<Value>(&data) {
        Ok(Value::Object(m)) => m,
        _ => return Err(Error::User("This link's key doesn't match (it may have been copied incompletely)".into())),
    };
    if vouches(key) {
        let seed = unb64u(util::as_str(bundle.get("seal"))).unwrap_or_default();
        if sealed_key(&seed, &seal_digest(&bundle)) != key {
            return Err(Error::User("Someone changed what this link points to, so SharD won't open it. Ask for a new link.".into()));
        }
    }
    let v = bundle.get("v").and_then(|v| v.as_i64()).unwrap_or(0);
    if !(v == 1 || v == 2) || !util::is_id(util::as_str(bundle.get("share_id"))) {
        return Err(Error::User("This link was made by a newer SharD".into()));
    }
    if v == 1 {
        let mut f = Map::new();
        for k in ["name", "size", "sha256", "chunk_size", "chunks", "mime", "thumbnail"] {
            f.insert(k.into(), bundle.get(k).cloned().unwrap_or(Value::Null));
        }
        f.insert("path".into(), bundle.get("name").cloned().unwrap_or(Value::Null));
        f.insert("uid".into(), bundle["share_id"].clone());
        let title = bundle.get("name").cloned().unwrap_or(Value::Null);
        bundle.insert("v".into(), json!(2));
        bundle.insert("title".into(), title);
        bundle.insert("files".into(), json!([f]));
    }
    match bundle.get("files") {
        Some(Value::Array(a)) if !a.is_empty() && a.iter().all(|f| f.is_object()) => {}
        _ => return Err(Error::User("This link's file list is damaged".into())),
    }
    Ok(bundle)
}

/// A normal encrypted manifest for one file of the link, with the link key
/// wrapped under this user's master key; refs are webhook message ids.
pub fn bundle_manifest(bundle: &Map<String, Value>, key: &[u8], master: &MasterKey, index: usize) -> Result<Manifest> {
    let damaged = |e: String| Error::User(format!("This link's file list is damaged: {e}"));
    let f = bundle.get("files").and_then(|f| f.get(index)).ok_or_else(|| Error::User("This link has no such file".into()))?;
    let uid = match f.get("uid") {
        Some(Value::String(s)) => s.clone(),
        Some(v) if !v.is_null() => v.to_string(),
        _ => return Err(Error::User("This link has no such file".into())),
    };
    let wrapped = crypto::wrap_key(master, &uid, key);
    let num = |v: Option<&Value>, what: &str| -> Result<u64> {
        match v {
            Some(Value::Number(n)) => n.as_u64().ok_or_else(|| damaged(format!("bad {what}"))),
            Some(Value::String(s)) => s.parse().map_err(|_| damaged(format!("bad {what}"))),
            _ => Err(damaged(format!("missing {what}"))),
        }
    };
    let mut chunks = Vec::new();
    for c in f.get("chunks").and_then(|c| c.as_array()).ok_or_else(|| damaged("no chunks".into()))? {
        chunks.push(ChunkEntry {
            sequence: num(c.get("sequence"), "sequence")?,
            offset: num(c.get("offset"), "offset")?,
            length: num(c.get("length"), "length")?,
            sha256: util::as_str(c.get("sha256")).to_string(),
            storage_ref: crate::storage::discord::id_string(c.get("message_id")),
        });
    }
    let name: String = match f.get("name") {
        Some(Value::String(s)) => s.chars().take(255).collect(),
        _ => return Err(damaged("no name".into())),
    };
    let mut m = Manifest::new(name, num(f.get("size"), "size")?, util::as_str(f.get("sha256")).to_string(), num(f.get("chunk_size"), "chunk_size")?, "link".into());
    m.chunks = chunks;
    m.encryption_scheme = ENCRYPTION_AES_GCM.into();
    m.key_ref = Some(master.key_ref());
    m.wrapped_key = Some(wrapped);
    m.file_uid = uid;
    m.validate().map_err(|e| damaged(e.to_string()))?;
    Ok(m)
}

fn write_json(path: &Path, v: &Map<String, Value>) -> Result<()> {
    util::write_json_pretty(path, &Value::Object(v.clone()), 1)
}

pub struct Sharing {
    library: Weak<Library>,
    pub root: PathBuf,
    pub shares_path: PathBuf,
    pub received_path: PathBuf,
    pub received_thumbs: PathBuf,
    net: Net,
    lock: Mutex<()>,
    bundles: Mutex<HashMap<String, (f64, Map<String, Value>, Vec<u8>)>>,
    stop: Arc<tokio::sync::Notify>,
    stopped: std::sync::atomic::AtomicBool,
    /// Tests move this library's clock forward (expiry).
    pub clock_offset: Mutex<f64>,
}

/// Who made a link this user opened. Links made or opened before usernames
/// were included have only a display name, which counts as unverified.
fn shared_by(rec: &Value) -> SharedBy {
    SharedBy::link(util::as_str(rec.get("from_user")), util::as_str(rec.get("from")))
}

impl Sharing {
    pub fn now(&self) -> f64 {
        util::now() + *self.clock_offset.lock().unwrap()
    }

    pub fn new(library: Weak<Library>, root: &Path, net: Net) -> Sharing {
        Sharing {
            library,
            root: root.to_path_buf(),
            shares_path: root.join("shares.json"),
            received_path: root.join("received_links.json"),
            received_thumbs: root.join("received_thumbnails"),
            net,
            lock: Mutex::new(()),
            bundles: Mutex::new(HashMap::new()),
            stop: Arc::new(tokio::sync::Notify::new()),
            stopped: Default::default(),
            clock_offset: Mutex::new(0.0),
        }
    }

    fn lib(&self) -> Result<Arc<Library>> {
        self.library.upgrade().ok_or(Error::Stopping)
    }

    fn host(&self) -> Result<(DiscordSetup, String)> {
        let cfg = crate::config::UserConfig::load(&self.root.join("config.json"));
        if !cfg.has_bot() {
            return Err(Error::User("Share links need your Discord bot. Connect it in Settings first.".into()));
        }
        Ok((DiscordSetup::new(&self.net, &cfg.discord_bot_token), cfg.discord_guild_id))
    }

    pub fn hook(&self, id: &str, token: &str) -> Result<WebhookClient> {
        WebhookClient::new(&self.net, id, token)
    }

    pub fn start_sweeper(self: &Arc<Self>) {
        self.stopped.store(false, std::sync::atomic::Ordering::SeqCst);
        let me = Arc::downgrade(self);
        let stop = self.stop.clone();
        let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
        rt.spawn(async move {
            loop {
                {
                    let Some(s) = me.upgrade() else { return };
                    if s.stopped.load(std::sync::atomic::Ordering::SeqCst) {
                        return;
                    }
                    if let Err(e) = s.sweep().await {
                        crate::log_warn!("Link sweep failed: {e}");
                    }
                }
                if tokio::time::timeout(std::time::Duration::from_secs(3600), stop.notified()).await.is_ok() {
                    return;
                }
            }
        });
    }

    pub fn stop(&self) {
        self.stopped.store(true, std::sync::atomic::Ordering::SeqCst);
        self.stop.notify_waiters();
    }

    // --- links I made -------------------------------------------------------------

    pub fn shares(&self) -> Map<String, Value> {
        util::read_json_object(&self.shares_path)
    }

    fn public_share(sid: &str, r: &Value) -> Value {
        let frag = match r.get("fragment").and_then(|f| f.as_str()).filter(|f| !f.is_empty()) {
            Some(f) => f.to_string(),
            None => util::unb64(util::as_str(r.get("key"))).map(|k| b64u(&k)).unwrap_or_default(),
        };
        json!({
            "id": sid, "file_id": r.get("file_id"), "name": r.get("name"), "size": r.get("size"),
            "count": r.get("count").cloned().unwrap_or(json!(1)), "protection": r.get("protection").cloned().unwrap_or(json!("plain")),
            "recipient": r.get("recipient").cloned().unwrap_or(json!("")),
            "created_at": r.get("created_at"), "expires_at": r.get("expires_at"),
            "link": make_link(util::as_str(r.get("webhook_id")), util::as_str(r.get("webhook_token")), &crate::storage::discord::id_string(r.get("bundle_id")), &frag),
        })
    }

    pub fn list_shares(&self) -> Vec<Value> {
        let mut out: Vec<Value> = self.shares().iter().filter(|(s, _)| !s.starts_with('_')).map(|(s, r)| Self::public_share(s, r)).collect();
        out.sort_by(|a, b| util::as_f64(b.get("created_at")).unwrap_or(0.0).partial_cmp(&util::as_f64(a.get("created_at")).unwrap_or(0.0)).unwrap_or(std::cmp::Ordering::Equal));
        out
    }

    fn contact_name(&self, pub_key: &[u8]) -> String {
        util::read_json_object(&self.contacts_path()).get(&b64u(pub_key)).and_then(|c| c.get("name")).and_then(|n| n.as_str()).unwrap_or("").to_string()
    }

    /// A link to files and/or folders (a snapshot of what is in them now).
    pub async fn create_many(&self, file_ids: &[String], folder_ids: &[String], days: i64, password: Option<&str>, to: Option<&str>, on_progress: Option<&(dyn Fn(usize, usize) + Send + Sync)>) -> Result<Value> {
        if !(MIN_LINK_DAYS..=LINK_DAYS).contains(&days) {
            return Err(Error::User(format!("A link can last {MIN_LINK_DAYS} to {LINK_DAYS} days")));
        }
        if password.is_some() && to.is_some() {
            return Err(Error::User("Choose a password or a person, not both".into()));
        }
        let (mut recipient_pub, mut recipient) = (None, String::new());
        if let Some(t) = to {
            let (p, n) = parse_id(t).map_err(|e| Error::User(e.to_string()))?;
            recipient = if n.is_empty() { self.contact_name(&p) } else { n };
            recipient_pub = Some(p);
        }
        if let Some(pw) = password {
            lock_with_password(&[0u8; KEY_BYTES], pw).map_err(|e| Error::User(e.to_string()))?; // check it before any work
        }
        let lib = self.lib()?;
        let engine = &lib.engine;
        for fid in file_ids {
            let m = engine.store.load(fid)?;
            if lib.in_trash(&m) {
                return Err(Error::User("Restore the file from the trash before sharing it".into()));
            }
            if !m.version_of.is_empty() {
                return Err(Error::User("Restore that older version before sharing it".into()));
            }
        }
        let items = lib.zip_items(file_ids, folder_ids)?;
        if items.is_empty() {
            return Err(Error::User("There is nothing to share in that folder".into()));
        }
        if items.len() > MAX_LINK_FILES {
            return Err(Error::User(format!("One link can hold up to {MAX_LINK_FILES} files")));
        }
        let mut manifests = Vec::new();
        for (fid, arc) in &items {
            manifests.push((fid.clone(), arc.clone(), engine.store.load(fid)?));
        }
        let total_chunks: usize = manifests.iter().map(|(_, _, m)| m.chunks.len()).sum();
        if total_chunks * 200 + manifests.len() * 400 > BUNDLE_BUDGET {
            return Err(Error::User("That is too much for one link. Share fewer files or a smaller folder.".into()));
        }
        let title = if items.len() == 1 && folder_ids.is_empty() {
            manifests[0].2.original_filename.clone()
        } else if folder_ids.len() == 1 && file_ids.is_empty() {
            lib.folders.get(&folder_ids[0])?.name
        } else {
            format!("{} files", items.len())
        };

        let (host, guild) = self.host()?;
        let share_id = util::new_id();
        let mut files = Vec::new();
        for (i, (fid, arc, m)) in manifests.iter().enumerate() {
            let pieces: Vec<Value> = m.chunks.iter().map(|c| json!({"sequence": c.sequence, "offset": c.offset, "length": c.length, "sha256": c.sha256})).collect();
            let thumb = if i < MAX_LINK_THUMBS { lib.thumbs.read(fid).map(|b| json!(util::b64(&b))) } else { None };
            files.push(json!({
                "name": m.original_filename, "path": arc, "uid": if i == 0 { share_id.clone() } else { format!("{share_id}.{i}") },
                "size": m.size_bytes, "sha256": m.sha256,
                "chunk_size": m.chunk_size, "chunks": pieces, "mime": guess_mime(&m.original_filename),
                "thumbnail": thumb.unwrap_or(Value::Null),
            }));
        }
        let created = self.now();
        let mut bundle = json!({
            "v": 2, "share_id": share_id, "title": title, "files": files, "from": lib.owner_name.read().unwrap().clone(),
            "from_user": lib.owner_username.read().unwrap().clone(),
            "to": recipient, "created_at": created, "expires_at": created + days as f64 * DAY,
        });
        let unsealed = bundle.as_object().cloned().unwrap_or_default();
        let (key, seal) = crate::engine::cpu(move || seal_key(&unsealed)).await;
        bundle["seal"] = json!(seal);
        let channel = host.create_link_channel(&guild).await?;
        let made: Result<(String, String, Value, String)> = async {
            let (hook_id, hook_token) = host.create_webhook(&channel).await?;
            let hook = self.hook(&hook_id, &hook_token)?;
            let mut done = 0;
            for (i, (_, _, m)) in manifests.iter().enumerate() {
                let source = engine.adapter_for(m)?;
                let mine = cipher_for(m, engine.keyring())?;
                let out = FileCipher::new(&key, util::as_str(bundle["files"][i].get("uid")));
                for (j, c) in m.chunks.iter().enumerate() {
                    let data = read_chunk(source.as_ref(), c, mine.clone(), engine.retry).await?;
                    let blob = Bytes::from(out.encrypt(c.sequence, &data));
                    drop(data);
                    let mid = with_retries(LINK_RETRY, || hook.post(blob.clone())).await?;
                    bundle["files"][i]["chunks"][j]["message_id"] = json!(mid);
                    done += 1;
                    if let Some(cb) = on_progress {
                        cb(done, total_chunks);
                    }
                }
            }
            let sealed = Bytes::from(seal_bundle(&key, &bundle));
            if sealed.len() > MAX_BUNDLE_BYTES {
                return Err(Error::User("That is too much for one link. Share fewer files or a smaller folder.".into()));
            }
            let bundle_id = with_retries(LINK_RETRY, || hook.post(sealed.clone())).await?;
            Ok((hook_id, hook_token, bundle, bundle_id))
        }
        .await;
        let (hook_id, hook_token, bundle, bundle_id) = match made {
            Ok(x) => x,
            Err(e) => {
                if let Err(e2) = host.delete_channel(&channel).await {
                    crate::log_warn!("Could not delete unfinished link channel: {e2}"); // retried by sweep
                    self.remember_channel(&channel);
                }
                return Err(e);
            }
        };
        let (fragment, protection) = if let Some(pw) = password {
            (lock_with_password(&key, pw)?, "password")
        } else if let Some(p) = &recipient_pub {
            (lock_for_person(&key, p), "person")
        } else {
            (b64u(&key), "plain")
        };
        let mut rec = json!({
            "file_id": manifests[0].0, "file_ids": manifests.iter().map(|x| x.0.clone()).collect::<Vec<_>>(), "name": title,
            "size": manifests.iter().map(|x| x.2.size_bytes).sum::<u64>(), "count": manifests.len(),
            "protection": protection, "recipient": recipient, "fragment": fragment, "channel_id": channel,
            "webhook_id": hook_id, "webhook_token": hook_token, "bundle_id": bundle_id,
            "created_at": bundle["created_at"], "expires_at": bundle["expires_at"],
        });
        if protection == "plain" {
            rec["key"] = json!(util::b64(&key));
        }
        // lets whoever opens the link fetch pieces straight from this PC (only this derived key is kept)
        rec["peer_key"] = json!(util::b64(&crate::peer::crypto::link_psk(&key, &share_id)));
        {
            let _g = self.lock.lock().unwrap();
            let mut shares = self.shares();
            shares.insert(share_id.clone(), rec.clone());
            write_json(&self.shares_path, &shares)?;
        }
        let how = match protection {
            "password" => " with a password".to_string(),
            "person" => format!(" with {} only", if recipient.is_empty() { "one person" } else { &recipient }),
            _ => " as a link".to_string(),
        };
        let exp = util::as_f64(rec.get("expires_at")).unwrap_or(0.0);
        let files: Vec<String> = manifests.iter().take(50).map(|x| x.0.clone()).collect();
        lib.record(
            "share_created",
            &format!("Shared {}{how}, expires {}", util::quoted(&title), util::short_date(exp)),
            json!({"share_id": share_id, "protection": protection, "files": files, "expires_at": exp}),
        );
        Ok(Self::public_share(&share_id, &rec))
    }

    // --- SharD ID and contacts ------------------------------------------------------

    pub fn contacts_path(&self) -> PathBuf {
        self.root.join("contacts.json")
    }

    pub fn my_id(&self) -> Result<Value> {
        let lib = self.lib()?;
        let text = my_id(&lib.keyring().primary(), &lib.owner_name.read().unwrap());
        let (p, _) = parse_id(&text)?;
        Ok(json!({"id": text, "fingerprint": fingerprint(&p)}))
    }

    pub fn contacts(&self) -> Vec<Value> {
        let mut out: Vec<Value> = util::read_json_object(&self.contacts_path())
            .iter()
            .filter_map(|(k, c)| {
                let p = unb64u(k).ok()?;
                Some(json!({"id": format!("shard://id/{k}"), "name": c.get("name").cloned().unwrap_or(json!("")),
                            "fingerprint": fingerprint(&p), "added_at": c.get("added_at").cloned().unwrap_or(json!(0))}))
            })
            .collect();
        out.sort_by_key(|c| util::fold(util::as_str(c.get("name"))));
        out
    }

    pub fn add_contact(&self, text: &str, name: &str) -> Result<Value> {
        let (p, given) = parse_id(text).map_err(|e| Error::User(e.to_string()))?;
        let n = if !name.is_empty() { name } else if !given.is_empty() { &given } else { "Someone" };
        let n: String = n.trim().chars().take(60).collect();
        {
            let _g = self.lock.lock().unwrap();
            let mut d = util::read_json_object(&self.contacts_path());
            d.insert(b64u(&p), json!({"name": n, "added_at": self.now()}));
            write_json(&self.contacts_path(), &d)?;
        }
        let id = format!("shard://id/{}", b64u(&p));
        self.contacts().into_iter().find(|c| c["id"] == id).ok_or_else(|| Error::NotFound(id))
    }

    pub fn remove_contact(&self, text: &str) -> Result<()> {
        let (p, _) = parse_id(text).map_err(|e| Error::User(e.to_string()))?;
        let _g = self.lock.lock().unwrap();
        let mut d = util::read_json_object(&self.contacts_path());
        if d.remove(&b64u(&p)).is_none() {
            return Err(Error::NotFound(text.into()));
        }
        write_json(&self.contacts_path(), &d)
    }

    fn remember_channel(&self, ch: &str) {
        let _g = self.lock.lock().unwrap();
        let mut shares = self.shares();
        let mut left: Vec<String> = shares.get("_channels_to_delete").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
        if !left.contains(&ch.to_string()) {
            left.push(ch.to_string());
        }
        left.sort();
        shares.insert("_channels_to_delete".into(), json!(left));
        let _ = write_json(&self.shares_path, &shares);
    }

    /// Delete the webhook (the link stops working everywhere), then the channel.
    pub async fn revoke(&self, share_id: &str, expired: bool) -> Result<()> {
        let rec = self.shares().get(share_id).cloned().filter(|_| !share_id.starts_with('_')).ok_or_else(|| Error::NotFound(share_id.into()))?;
        let hook = self.hook(util::as_str(rec.get("webhook_id")), util::as_str(rec.get("webhook_token")))?;
        with_retries(LINK_RETRY, || hook.delete_webhook()).await?;
        {
            let _g = self.lock.lock().unwrap();
            let mut shares = self.shares();
            shares.remove(share_id);
            write_json(&self.shares_path, &shares)?;
        }
        self.remember_channel(&crate::storage::discord::id_string(rec.get("channel_id")));
        if let Ok(lib) = self.lib() {
            let q = util::quoted(util::as_str(rec.get("name")));
            if expired {
                lib.record("share_expired", &format!("The link to {q} expired and was turned off"), json!({"share_id": share_id}));
            } else {
                lib.record("share_revoked", &format!("Turned off the link to {q}"), json!({"share_id": share_id}));
            }
        }
        self.delete_leftover_channels().await;
        Ok(())
    }

    async fn delete_leftover_channels(&self) {
        let pending: Vec<String> = self.shares().get("_channels_to_delete").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
        if pending.is_empty() {
            return;
        }
        let Ok((host, _)) = self.host() else { return };
        let mut done = Vec::new();
        for ch in &pending {
            match host.delete_channel(ch).await {
                Ok(()) => done.push(ch.clone()),
                Err(e) => crate::log_warn!("Could not delete link channel {ch}: {e}"),
            }
        }
        let _g = self.lock.lock().unwrap();
        let mut shares = self.shares();
        let left: Vec<String> = shares.get("_channels_to_delete").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).filter(|c| !done.contains(c)).collect()).unwrap_or_default();
        if left.is_empty() {
            shares.remove("_channels_to_delete");
        } else {
            shares.insert("_channels_to_delete".into(), json!(left));
        }
        let _ = write_json(&self.shares_path, &shares);
    }

    /// Revoke links past their days; finish deleting old channels.
    pub async fn sweep(&self) -> Result<usize> {
        let now = self.now();
        let mut revoked = 0;
        for (sid, rec) in self.shares() {
            if sid.starts_with('_') || util::as_f64(rec.get("expires_at")).unwrap_or(0.0) > now {
                continue;
            }
            match self.revoke(&sid, true).await {
                Ok(()) => revoked += 1,
                Err(e) => crate::log_warn!("Could not revoke expired link {sid}: {e}"),
            }
        }
        self.delete_leftover_channels().await;
        Ok(revoked)
    }

    // --- links I opened ---------------------------------------------------------------

    pub fn received_map(&self) -> Map<String, Value> {
        util::read_json_object(&self.received_path)
    }

    async fn fetch(&self, link: &str, fresh: bool) -> Result<(Map<String, Value>, Vec<u8>, WebhookClient)> {
        let (hook_id, token, bundle_id, key) = parse_link(link)?;
        let hook = self.hook(&hook_id, &token)?;
        let ck = hex::encode(Sha256::digest(link.as_bytes()));
        if !fresh {
            if let Some((at, b, k)) = self.bundles.lock().unwrap().get(&ck).cloned() {
                if self.now() - at < BUNDLE_CACHE_SECONDS {
                    return Ok((b, k, hook));
                }
            }
        }
        let blob = match with_retries(LINK_RETRY, || hook.get_piece(&bundle_id)).await {
            Ok(b) => b,
            Err(Error::LinkGone(_)) => return Err(Error::User("This link was revoked or has expired".into())),
            Err(e) => return Err(e),
        };
        let bundle = open_bundle(&key, &blob)?;
        if util::as_f64(bundle.get("expires_at")).unwrap_or(0.0) <= self.now() {
            return Err(Error::User("This link has expired".into()));
        }
        self.bundles.lock().unwrap().insert(ck, (self.now(), bundle.clone(), key.clone()));
        Ok((bundle, key, hook))
    }

    fn item_id(rid: &str, index: usize) -> String {
        if index == 0 {
            rid.to_string()
        } else {
            hex::encode(Sha256::digest(format!("{rid}:{index}").as_bytes()))[..32].to_string()
        }
    }

    pub fn thumbnail_path(&self, rid: &str, index: usize) -> PathBuf {
        if !util::is_id(rid) {
            return self.received_thumbs.join("-");
        }
        self.received_thumbs.join(format!("{}.webp", Self::item_id(rid, index)))
    }

    fn public_received(&self, rid: &str, rec: &Value) -> Value {
        let files: Vec<Value> = match rec.get("files").and_then(|f| f.as_array()).filter(|a| !a.is_empty()) {
            Some(a) => a.clone(),
            None => vec![json!({"name": rec.get("name"), "path": rec.get("name"), "size": rec.get("size"), "mime": rec.get("mime")})],
        };
        let exp = util::as_f64(rec.get("expires_at")).unwrap_or(0.0);
        let files_out: Vec<Value> = files
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let mut f = f.clone();
                f["index"] = json!(i);
                f["has_thumbnail"] = json!(self.thumbnail_path(rid, i).is_file());
                f
            })
            .collect();
        json!({
            "id": rid, "name": rec.get("name"), "size": rec.get("size"), "mime": rec.get("mime"),
            "shared_by": shared_by(rec), "expires_at": rec.get("expires_at"), "opened_at": rec.get("opened_at"),
            "expired": exp <= self.now(), "saved_file_id": rec.get("saved_file_id").cloned().unwrap_or(Value::Null),
            "has_thumbnail": self.thumbnail_path(rid, 0).is_file(), "count": files.len(),
            "protection": rec.get("protection").cloned().unwrap_or(json!("plain")), "files": files_out,
        })
    }

    /// Open a link (asking for its password, or checking it was sent here).
    pub async fn open_link(&self, link: &str, password: Option<&str>) -> Result<Value> {
        let (hook_id, token, bundle_id, frag) = parse_link_parts(link)?;
        let lib = self.lib()?;
        let key = match unlock(&frag, password, &lib.keyring().all()) {
            Ok(k) => k,
            Err(e @ Error::LinkLocked { .. }) => return Err(e),
            Err(e) => return Err(Error::User(e.to_string())),
        };
        let protection = kind_of(&frag);
        let link = make_link(&hook_id, &token, &bundle_id, &b64u(&key));
        let (bundle, _, _) = self.fetch(&link, true).await?;
        let rid = util::as_str(bundle.get("share_id")).to_string();
        let bfiles = bundle["files"].as_array().cloned().unwrap_or_default();
        let mut files = Vec::new();
        for f in bfiles.iter().take(MAX_LINK_FILES) {
            let name = f.get("name").and_then(|n| n.as_str()).ok_or_else(|| Error::User("This link's file list is damaged".into()))?;
            let size = f.get("size").and_then(|s| s.as_u64()).ok_or_else(|| Error::User("This link's file list is damaged".into()))?;
            let path = f.get("path").and_then(|p| p.as_str()).filter(|p| !p.is_empty()).unwrap_or(name);
            let mime = f.get("mime").and_then(|m| m.as_str()).filter(|m| !m.is_empty()).unwrap_or("application/octet-stream");
            files.push(json!({"name": name.chars().take(255).collect::<String>(), "path": path.chars().take(1024).collect::<String>(),
                              "size": size, "mime": mime.chars().take(100).collect::<String>()}));
        }
        let (rec, first) = {
            let _g = self.lock.lock().unwrap();
            let mut received = self.received_map();
            let mut rec = received.get(&rid).cloned().unwrap_or(json!({}));
            let title = bundle.get("title").and_then(|t| t.as_str()).filter(|t| !t.is_empty()).map(|s| s.to_string()).unwrap_or_else(|| util::as_str(files[0].get("name")).to_string());
            rec["link"] = json!(link);
            rec["name"] = json!(title.chars().take(255).collect::<String>());
            rec["size"] = json!(files.iter().map(|f| f["size"].as_u64().unwrap_or(0)).sum::<u64>());
            rec["from"] = json!(util::as_str(bundle.get("from")).chars().take(100).collect::<String>());
            rec["from_user"] = json!(util::as_str(bundle.get("from_user")).chars().take(100).collect::<String>());
            rec["mime"] = if files.len() == 1 { files[0]["mime"].clone() } else { json!("inode/directory") };
            rec["files"] = json!(files);
            rec["protection"] = json!(protection);
            rec["expires_at"] = json!(util::as_f64(bundle.get("expires_at")).unwrap_or(0.0));
            if rec.get("opened_at").is_none() {
                rec["opened_at"] = json!(self.now());
            }
            let first = rec.get("opened_logged").is_none();
            rec["opened_logged"] = json!(true);
            received.insert(rid.clone(), rec.clone());
            write_json(&self.received_path, &received)?;
            (rec, first)
        };
        if first {
            let by = shared_by(&rec);
            let sender = if by.name.is_empty() { String::new() } else { format!(" from {}{}", if by.account { "@" } else { "" }, by.name) };
            lib.record("link_opened", &format!("Opened a shared link to {}{sender}", util::quoted(util::as_str(rec.get("name")))), json!({"link_id": rid}));
        }
        let thumbs = ThumbnailCache::open(&self.received_thumbs);
        for (i, f) in bfiles.iter().take(MAX_LINK_FILES).enumerate() {
            if let Some(t) = f.get("thumbnail").and_then(|t| t.as_str()) {
                if let Ok(raw) = util::unb64(t) {
                    thumbs.make(&Self::item_id(&rid, i), &raw); // decoded and re-encoded, never kept as sent
                }
            }
        }
        Ok(self.public_received(&rid, &rec))
    }

    pub fn list_received(&self) -> Vec<Value> {
        let mut out: Vec<Value> = self.received_map().iter().map(|(r, rec)| self.public_received(r, rec)).collect();
        out.sort_by(|a, b| util::as_f64(b.get("opened_at")).unwrap_or(0.0).partial_cmp(&util::as_f64(a.get("opened_at")).unwrap_or(0.0)).unwrap_or(std::cmp::Ordering::Equal));
        out
    }

    pub fn received(&self, rid: &str) -> Result<Value> {
        let r = self.received_map();
        let rec = r.get(rid).ok_or_else(|| Error::NotFound(rid.into()))?;
        Ok(self.public_received(rid, rec))
    }

    pub fn forget_received(&self, rid: &str) -> Result<()> {
        let rec = {
            let _g = self.lock.lock().unwrap();
            let mut r = self.received_map();
            let rec = r.remove(rid).ok_or_else(|| Error::NotFound(rid.into()))?;
            write_json(&self.received_path, &r)?;
            rec
        };
        let count = rec.get("files").and_then(|f| f.as_array()).map(|a| a.len()).unwrap_or(1).max(1);
        if let Ok(lib) = self.lib() {
            for i in 0..count {
                let _ = std::fs::remove_file(self.thumbnail_path(rid, i));
                lib.chunk_cache.forget(&Self::cache_id(rid, i));
            }
        }
        Ok(())
    }

    fn cache_id(rid: &str, i: usize) -> String {
        if i == 0 {
            format!("link:{rid}")
        } else {
            format!("link:{rid}:{i}")
        }
    }

    async fn manifest(&self, rid: &str, index: usize) -> Result<(Manifest, WebhookClient)> {
        let rec = self.received_map().get(rid).cloned().ok_or_else(|| Error::NotFound(rid.into()))?;
        let (bundle, key, hook) = self.fetch(util::as_str(rec.get("link")), false).await?;
        let lib = self.lib()?;
        Ok((bundle_manifest(&bundle, &key, &lib.keyring().primary(), index)?, hook))
    }

    pub async fn reader(&self, rid: &str, index: usize) -> Result<RangeReader> {
        let (m, hook) = self.manifest(rid, index).await?;
        let lib = self.lib()?;
        RangeReader::new(&Self::cache_id(rid, index), Arc::new(m), Arc::new(hook), lib.chunk_cache.clone(), LINK_RETRY, lib.engine.keyring())
    }

    /// "Add all to my SharD": a folder named after the link and one upload per file.
    pub async fn save_all(&self, rid: &str, folder_id: &str) -> Result<Value> {
        let rec = self.received_map().get(rid).cloned().ok_or_else(|| Error::NotFound(rid.into()))?;
        let files = rec.get("files").and_then(|f| f.as_array()).cloned().unwrap_or_default();
        if files.len() <= 1 {
            return Ok(json!({"jobs": [self.save_to_library(rid, folder_id, 0, true).await?], "folder_id": folder_id}));
        }
        let lib = self.lib()?;
        lib.check_upload_folder(folder_id)?;
        lib.check_disk_space(files.iter().map(|f| f["size"].as_u64().unwrap_or(0)).max().unwrap_or(0))?;
        let name = util::as_str(rec.get("name")).to_string();
        let top = util::as_str(lib.create_folder(&name, folder_id).await?.get("id")).to_string();
        let mut made: HashMap<String, String> = HashMap::new();
        made.insert(String::new(), top.clone());
        let mut jobs = Vec::new();
        for (i, f) in files.iter().enumerate() {
            let p = f.get("path").and_then(|p| p.as_str()).filter(|p| !p.is_empty()).unwrap_or(util::as_str(f.get("name")));
            let mut parts: Vec<&str> = p.split('/').filter(|x| !x.is_empty()).collect();
            parts.pop();
            if !parts.is_empty() && parts[0] == name {
                parts.remove(0); // the link's own top folder is the new folder
            }
            let mut where_ = String::new();
            for part in parts {
                let k = format!("{where_}/{part}");
                if !made.contains_key(&k) {
                    let parent = made[&where_].clone();
                    let id = util::as_str(lib.create_folder(part, &parent).await?.get("id")).to_string();
                    made.insert(k.clone(), id);
                }
                where_ = k;
            }
            jobs.push(self.save_to_library(rid, &made[&where_].clone(), i, false).await?);
        }
        {
            let _g = self.lock.lock().unwrap();
            let mut r = self.received_map();
            if let Some(x) = r.get_mut(rid) {
                x["saved_folder_id"] = json!(top);
                write_json(&self.received_path, &r)?;
            }
        }
        Ok(json!({"jobs": jobs, "folder_id": top}))
    }

    /// "Add to my SharD": download and verify the whole file, then upload it
    /// through this user's own storage (a normal background upload).
    pub async fn save_to_library(&self, rid: &str, folder_id: &str, index: usize, record: bool) -> Result<Value> {
        let (m, hook) = self.manifest(rid, index).await?;
        let lib = self.lib()?;
        lib.check_upload_folder(folder_id)?;
        lib.check_disk_space(m.size_bytes)?;
        let (job_id, path) = lib.transfers.new_upload_path();
        let rec = self.received_map().get(rid).cloned().unwrap_or_default();
        let link = util::as_str(rec.get("link")).to_string();
        let source = lib.peer.link_source(rid, index, &link);
        if let Err(e) = reconstruct_file(&m, Arc::new(hook), &path, Some(&lib.engine.staging_root), true, LINK_RETRY, lib.engine.keyring.clone(), source).await {
            let _ = std::fs::remove_file(&path);
            return Err(e);
        }
        let job = lib.transfers.upload_from(&job_id, &path, &clean_filename(&m.original_filename), m.size_bytes, folder_id, "link", Some(shared_by(&rec)))?;
        let tp = self.thumbnail_path(rid, index);
        if tp.is_file() {
            lib.thumbs.make_from_file(util::as_str(job.get("file_id")), &tp); // keeps a video's or PDF's preview
        }
        if record {
            let _g = self.lock.lock().unwrap();
            let mut r = self.received_map();
            if let Some(x) = r.get_mut(rid) {
                x["saved_file_id"] = job["file_id"].clone();
                write_json(&self.received_path, &r)?;
            }
        }
        Ok(job)
    }
}

pub const _NONCE: usize = NONCE_BYTES;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_parse_and_bundles_open() {
        let key = util::random_bytes::<32>();
        let link = make_link("123", &"t".repeat(68), "456", &b64u(&key));
        let (h, t, b, k) = parse_link(&link).unwrap();
        assert_eq!((h.as_str(), t.len(), b.as_str(), k), ("123", 68, "456", key.to_vec()));
        assert!(parse_link("shard://link/1/short/2#x").is_err());
        let bundle = json!({"v": 1, "share_id": util::new_id(), "name": "a.txt", "size": 1, "sha256": "0".repeat(64),
                            "chunk_size": 10, "chunks": [], "mime": "text/plain"});
        let opened = open_bundle(&key, &seal_bundle(&key, &bundle)).unwrap();
        assert_eq!(opened["v"], 2);
        assert_eq!(opened["files"][0]["path"], "a.txt");
        assert!(open_bundle(&util::random_bytes::<32>(), &seal_bundle(&key, &bundle)).is_err());
    }
}
