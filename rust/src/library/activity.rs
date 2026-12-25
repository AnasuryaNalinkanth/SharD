//! Activity log: security-relevant events, sealed one per line in
//! `<user>/activity/activity.log` (+ `activity.1.log`), each line
//! `base64(b"SHDA1" + key_id + sealed(json))` under the master key: the
//! Python format, so logs carry over in both directions.

use std::collections::HashSet;
use std::fs;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use base64::Engine;
use serde_json::{json, Map, Value};

use crate::crypto::{Keyring, MasterKey};
use crate::error::Result;
use crate::util;

pub const MAGIC: &[u8] = b"SHDA1";
pub const AAD: &[u8] = b"shard:activity:v1";
pub const SEGMENT: usize = 2_500;
pub const MAX_ENTRIES: usize = 2 * SEGMENT;
pub const MAX_TEXT: usize = 300;

pub const TYPES: &[(&str, &str)] = &[
    ("sign_in", "account"),
    ("sign_out", "account"),
    ("bot_connected", "account"),
    ("bot_reconnected", "account"),
    ("upload", "files"),
    ("download", "files"),
    ("trash", "files"),
    ("restore", "files"),
    ("delete", "files"),
    ("empty_trash", "files"),
    ("share_created", "sharing"),
    ("share_revoked", "sharing"),
    ("share_expired", "sharing"),
    ("link_opened", "sharing"),
    ("link_saved", "sharing"),
    ("receive_created", "sharing"),
    ("receive_closed", "sharing"),
    ("receive_refused", "sharing"),
    ("received", "sharing"),
    ("sync_started", "sync"),
    ("sync_stopped", "sync"),
    ("sync_paused", "sync"),
    ("sync_resumed", "sync"),
    ("peer_settings", "sync"),
    ("key_changed", "security"),
    ("key_change_started", "security"),
    ("files_reencrypted", "security"),
    ("recovery_key_viewed", "security"),
    ("recovery_key_added", "security"),
    ("library_restored", "security"),
    ("privacy_settings", "security"),
    ("app_updated", "app"),
];
pub const CATEGORIES: &[&str] = &["account", "files", "sharing", "sync", "security", "app"];

pub fn category(t: &str) -> Option<&'static str> {
    TYPES.iter().find(|(k, _)| *k == t).map(|(_, c)| *c)
}

pub type OnChange = Box<dyn Fn() + Send + Sync>;

pub struct ActivityLog {
    pub root: PathBuf,
    keyring: Option<Arc<Keyring>>,
    lock: Mutex<usize>, // lines in the current file
    pub on_change: Mutex<Option<OnChange>>,
}

#[derive(Default)]
pub struct Query {
    pub types: HashSet<String>,
    pub categories: HashSet<String>,
    pub since: Option<f64>,
    pub until: Option<f64>,
    pub q: String,
    pub limit: usize,
    pub before: Option<f64>,
}

impl ActivityLog {
    pub fn open(root: &Path, keyring: Option<Arc<Keyring>>) -> Result<ActivityLog> {
        fs::create_dir_all(root)?;
        let count = line_count(&root.join("activity.log"));
        Ok(ActivityLog { root: root.to_path_buf(), keyring, lock: Mutex::new(count), on_change: Mutex::new(None) })
    }

    pub fn current(&self) -> PathBuf {
        self.root.join("activity.log")
    }

    pub fn previous(&self) -> PathBuf {
        self.root.join("activity.1.log")
    }

    fn seal(&self, entry: &Value, key: Option<&MasterKey>) -> Vec<u8> {
        let body = serde_json::to_vec(entry).unwrap();
        let primary = self.keyring.as_ref().map(|k| k.primary());
        let key = key.or(primary.as_deref());
        let raw = match key {
            None => [b"PLAIN".as_slice(), &body].concat(),
            Some(k) => [MAGIC, k.key_id.as_bytes(), &k.seal(&body, AAD)].concat(),
        };
        base64::engine::general_purpose::STANDARD.encode(raw).into_bytes()
    }

    fn open_line(&self, line: &[u8]) -> Option<Map<String, Value>> {
        let raw = base64::engine::general_purpose::STANDARD.decode(trim(line)).ok()?;
        let body = if let Some(plain) = raw.strip_prefix(b"PLAIN") {
            plain.to_vec()
        } else {
            if !raw.starts_with(MAGIC) || raw.len() < MAGIC.len() + 16 {
                return None;
            }
            let kid = String::from_utf8_lossy(&raw[MAGIC.len()..MAGIC.len() + 16]).to_string();
            let key = self.keyring.as_ref()?.get(Some(&kid)).ok()?;
            key.open(&raw[MAGIC.len() + 16..], AAD)?
        };
        match serde_json::from_slice::<Value>(&body).ok()? {
            Value::Object(m) => Some(m),
            _ => None,
        }
    }

    /// Add an entry. Never fails: the log must not break the action it describes.
    pub fn record(&self, t: &str, text: &str, details: Value) -> Option<Value> {
        if category(t).is_none() {
            crate::log_warn!("unknown activity type {t:?}");
            return None;
        }
        let text: String = text.chars().take(MAX_TEXT).collect();
        let details = if details.is_object() { details } else { json!({}) };
        let entry = json!({"id": util::new_id(), "at": util::now(), "type": t, "text": text, "details": details});
        let line = self.seal(&entry, None);
        let res = (|| -> std::io::Result<()> {
            let mut count = self.lock.lock().unwrap();
            if *count >= SEGMENT {
                util::replace(&self.current(), &self.previous())?;
                *count = 0;
            }
            let mut f = fs::OpenOptions::new().create(true).append(true).open(self.current())?;
            f.write_all(&line)?;
            f.write_all(b"\n")?;
            f.sync_all()?;
            *count += 1;
            Ok(())
        })();
        if let Err(e) = res {
            crate::log_warn!("Could not record activity ({t}): {e}");
            return None;
        }
        if let Some(cb) = self.on_change.lock().unwrap().as_ref() {
            cb();
        }
        Some(entry)
    }

    fn rewrite(&self, entries: Vec<Map<String, Value>>, key: Option<&MasterKey>, count: &mut usize) -> std::io::Result<()> {
        let mut entries = entries;
        entries.sort_by(|a, b| at(a).partial_cmp(&at(b)).unwrap_or(std::cmp::Ordering::Equal));
        if entries.len() > MAX_ENTRIES {
            entries.drain(..entries.len() - MAX_ENTRIES);
        }
        let split = entries.len().saturating_sub(SEGMENT);
        let (older, newer) = entries.split_at(split);
        for (path, part) in [(self.previous(), older), (self.current(), newer)] {
            let tmp = util::with_suffix(&path, ".tmp");
            let mut f = fs::File::create(&tmp)?;
            for e in part {
                f.write_all(&self.seal(&Value::Object(e.clone()), key))?;
                f.write_all(b"\n")?;
            }
            f.sync_all()?;
            drop(f);
            util::replace(&tmp, &path)?;
        }
        *count = newer.len();
        Ok(())
    }

    fn read(&self) -> (Vec<Map<String, Value>>, usize) {
        let mut out = Vec::new();
        let mut skipped = 0;
        for path in [self.previous(), self.current()] {
            let Ok(f) = fs::File::open(&path) else { continue };
            for line in std::io::BufReader::new(f).split(b'\n').map_while(|l| l.ok()) {
                if trim(&line).is_empty() {
                    continue;
                }
                match self.open_line(&line) {
                    Some(e) => out.push(e),
                    None => skipped += 1,
                }
            }
        }
        (out, skipped)
    }

    /// Every readable entry, oldest first.
    pub fn entries(&self) -> Vec<Map<String, Value>> {
        let _g = self.lock.lock().unwrap();
        self.read().0
    }

    pub fn query(&self, q: &Query) -> Value {
        let words: Vec<String> = util::fold(&q.q).split_whitespace().map(|s| s.to_string()).collect();
        let (entries, skipped) = {
            let _g = self.lock.lock().unwrap();
            self.read()
        };
        let mut out = Vec::new();
        for e in entries.iter().rev() {
            let a = at(e);
            let t = util::as_str(e.get("type"));
            if !q.types.is_empty() && !q.types.contains(t) {
                continue;
            }
            if !q.categories.is_empty() && !q.categories.contains(category(t).unwrap_or("")) {
                continue;
            }
            if q.since.is_some_and(|s| a < s) || q.until.is_some_and(|u| a > u) || q.before.is_some_and(|b| a >= b) {
                continue;
            }
            if !words.is_empty() {
                let text = util::fold(&match e.get("text") {
                    Some(Value::String(s)) => s.clone(),
                    Some(v) => v.to_string(),
                    None => String::new(),
                });
                if !words.iter().all(|w| text.contains(w.as_str())) {
                    continue;
                }
            }
            let mut item = e.clone();
            item.insert("category".into(), json!(category(t).unwrap_or("app")));
            out.push(Value::Object(item));
        }
        let limit = q.limit.clamp(1, MAX_ENTRIES);
        let total = out.len();
        out.truncate(limit);
        json!({"entries": out, "total": total, "more": total > limit, "unreadable": skipped})
    }

    pub fn export(&self) -> Value {
        Value::Array(self.entries().into_iter().map(Value::Object).collect())
    }

    /// Add entries from a backup that aren't here yet.
    pub fn merge(&self, entries: &Value) -> usize {
        let Some(list) = entries.as_array() else { return 0 };
        let mut count = self.lock.lock().unwrap();
        let (mine, _) = self.read();
        let have: HashSet<String> = mine.iter().map(|e| util::as_str(e.get("id")).to_string()).collect();
        let mut seen = HashSet::new();
        let new: Vec<Map<String, Value>> = list
            .iter()
            .filter_map(|e| e.as_object())
            .filter(|e| {
                let id = e.get("id").and_then(|i| i.as_str());
                id.is_some_and(|i| !have.contains(i) && seen.insert(i.to_string())) && category(util::as_str(e.get("type"))).is_some()
            })
            .cloned()
            .collect();
        let n = new.len();
        if n > 0 {
            let all: Vec<_> = mine.into_iter().chain(new).collect();
            if let Err(e) = self.rewrite(all, None, &mut count) {
                crate::log_warn!("Could not merge activity: {e}");
            }
        }
        n
    }

    /// Seal every entry again with `key` (after a new master key).
    pub fn reseal(&self, key: &MasterKey) -> usize {
        let mut count = self.lock.lock().unwrap();
        let (entries, _) = self.read();
        let n = entries.len();
        if let Err(e) = self.rewrite(entries, Some(key), &mut count) {
            crate::log_warn!("Could not reseal activity: {e}");
        }
        n
    }

    pub fn sealed_with(&self) -> HashSet<String> {
        let mut ids = HashSet::new();
        for path in [self.previous(), self.current()] {
            let Ok(raw) = fs::read(&path) else { continue };
            for line in raw.split(|b| *b == b'\n') {
                if let Ok(r) = base64::engine::general_purpose::STANDARD.decode(trim(line)) {
                    if r.starts_with(MAGIC) && r.len() >= MAGIC.len() + 16 {
                        ids.insert(String::from_utf8_lossy(&r[MAGIC.len()..MAGIC.len() + 16]).to_string());
                    }
                }
            }
        }
        ids
    }
}

fn at(e: &Map<String, Value>) -> f64 {
    util::as_f64(e.get("at")).unwrap_or(0.0)
}

fn trim(b: &[u8]) -> &[u8] {
    let s = b.iter().position(|c| !c.is_ascii_whitespace()).unwrap_or(b.len());
    let e = b.iter().rposition(|c| !c.is_ascii_whitespace()).map(|i| i + 1).unwrap_or(s);
    &b[s..e]
}

fn line_count(path: &Path) -> usize {
    fs::read(path).map(|r| r.split(|b| *b == b'\n').filter(|l| !trim(l).is_empty()).count()).unwrap_or(0)
}
