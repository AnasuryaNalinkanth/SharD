//! Back up the file list (manifests + thumbnails) to #shard-index, so a new
//! PC with the same bot and the recovery key gets the whole library back.
//!
//! Entry format (same as Python): `b"SHDX1" + key_id (16 ascii hex) +
//! sealed(json)` under that master key with AAD `shard:index:v1`. The JSON
//! holds the file id, the manifest (as a JSON string), the thumbnail and the
//! upload time; the folder table, album table and activity log are one entry
//! each (`"kind": "folders" | "albums" | "activity"`). Each entry carries
//! `saved_at`; restore keeps the newest copy.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{json, Map, Value};

use super::activity::ActivityLog;
use super::albums::AlbumStore;
use super::folders::FolderStore;
use super::tables::{self, Persist};
use super::thumbnails::ThumbnailCache;
use crate::crypto::{Keyring, MasterKey};
use crate::error::{Error, Result};
use crate::manifest::{Manifest, ManifestStore};
use crate::storage::DynStorage;
use crate::util;

pub const MAGIC: &[u8] = b"SHDX1";
pub const AAD: &[u8] = b"shard:index:v1";
pub const FOLDERS_KEY: &str = "__folders__";
pub const ALBUMS_KEY: &str = "__albums__";
pub const ACTIVITY_KEY: &str = "__activity__";
pub const PLAYLISTS_KEY: &str = "__playlists__";
pub const RECEIVE_KEY: &str = "__receive__";
pub const TABLE_KEYS: [(&str, &str); 5] =
    [(FOLDERS_KEY, "folders"), (ALBUMS_KEY, "albums"), (ACTIVITY_KEY, "activity"), (PLAYLISTS_KEY, "playlists"), (RECEIVE_KEY, "receive")];

pub fn table_kind(key: &str) -> Option<&'static str> {
    TABLE_KEYS.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct RestoreReport {
    pub restored: usize,
    pub already_here: usize,
    pub no_key: usize,
    pub unreadable: usize,
    pub folders: usize,
    pub albums: usize,
    pub activity: usize,
    pub playlists: usize,
    pub receive: usize,
}

/// Which #shard-index entry holds each file and table, and which ones need
/// writing again ("dirty"). The `backup_refs` table of the file index
/// (0.11.0+), or `catalog_refs.json` + `catalog_refs.dirty.json`.
pub enum RefStore {
    Json { refs_path: PathBuf, dirty_path: PathBuf },
    Db(Arc<crate::index_db::IndexDb>),
}

impl RefStore {
    /// `side` is where the library keeps its side tables; `refs_path` the
    /// JSON file used when that is not the database.
    pub fn open(side: &Persist, refs_path: &Path) -> RefStore {
        match side {
            Persist::Db(db) => RefStore::Db(db.clone()),
            Persist::Json(_) => {
                let stem = refs_path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                RefStore::Json { refs_path: refs_path.to_path_buf(), dirty_path: refs_path.with_file_name(format!("{stem}.dirty.json")) }
            }
        }
    }

    pub fn refs(&self) -> Map<String, Value> {
        match self {
            RefStore::Json { refs_path, .. } => util::read_json_object(refs_path),
            RefStore::Db(db) => db.with(tables::load_refs).unwrap_or_else(|e| {
                crate::log_warn!("Could not read the backup references: {e}");
                Map::new()
            }),
        }
    }

    fn dirty(&self) -> BTreeSet<String> {
        match self {
            RefStore::Json { dirty_path, .. } => match util::read_json(dirty_path) {
                Some(Value::Array(a)) => a.into_iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect(),
                _ => BTreeSet::new(),
            },
            RefStore::Db(db) => db.with(tables::load_dirty).unwrap_or_default(),
        }
    }

    /// Set (or remove, with None) one reference; returns the old one.
    fn set(&self, key: &str, r: Option<&str>) -> Result<Option<Value>> {
        match self {
            RefStore::Json { refs_path, .. } => {
                let mut refs = util::read_json_object(refs_path);
                let old = match r {
                    Some(r) => refs.insert(key.to_string(), json!(r)),
                    None => refs.remove(key),
                };
                util::write_json_pretty(refs_path, &Value::Object(refs), 1)?;
                Ok(old)
            }
            RefStore::Db(db) => Ok(db.transaction(|tx| tables::set_ref(tx, key, r))?.map(Value::String)),
        }
    }

    /// Add these references (restore), in one write.
    fn set_many(&self, add: &Map<String, Value>) -> Result<()> {
        match self {
            RefStore::Json { refs_path, .. } => {
                let mut refs = util::read_json_object(refs_path);
                refs.extend(add.clone());
                util::write_json_pretty(refs_path, &Value::Object(refs), 1)
            }
            RefStore::Db(db) => db.transaction(|tx| {
                for (k, v) in add {
                    if let Some(r) = v.as_str() {
                        tables::set_ref(tx, k, Some(r))?;
                    }
                }
                Ok(())
            }),
        }
    }

    fn set_dirty(&self, key: &str, dirty: bool) {
        let r = match self {
            RefStore::Json { dirty_path, .. } => {
                let mut keys = self.dirty();
                if keys.contains(key) == dirty {
                    return;
                }
                if dirty {
                    keys.insert(key.to_string());
                } else {
                    keys.remove(key);
                }
                util::write_json(dirty_path, &json!(keys.into_iter().collect::<Vec<_>>()))
            }
            RefStore::Db(db) => db.with(|c| tables::set_dirty(c, key, dirty)),
        };
        if let Err(e) = r {
            crate::log_warn!("Could not save the backup mark for {key}: {e}");
        }
    }
}

pub struct CatalogBackup {
    pub adapter: DynStorage,
    store: Arc<crate::engine::FileEngine>,
    thumbs: Arc<ThumbnailCache>,
    keyring: Arc<Keyring>,
    pub refs: RefStore,
    folders: Arc<FolderStore>,
    albums: Arc<AlbumStore>,
    activity: Arc<ActivityLog>,
    /// music playlists (set by the library; same table shape as albums)
    pub playlists: std::sync::RwLock<Option<Arc<AlbumStore>>>,
    /// links other people send files to (set by the library)
    pub receive: std::sync::RwLock<Option<Arc<crate::sharing::receive::ReceiveStore>>>,
    lock: Mutex<()>,
}

impl CatalogBackup {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        adapter: DynStorage,
        engine: Arc<crate::engine::FileEngine>,
        thumbs: Arc<ThumbnailCache>,
        keyring: Arc<Keyring>,
        refs: RefStore,
        folders: Arc<FolderStore>,
        albums: Arc<AlbumStore>,
        activity: Arc<ActivityLog>,
    ) -> CatalogBackup {
        CatalogBackup {
            adapter,
            store: engine,
            thumbs,
            keyring,
            refs,
            folders,
            albums,
            activity,
            playlists: Default::default(),
            receive: Default::default(),
            lock: Mutex::new(()),
        }
    }

    fn store(&self) -> &ManifestStore {
        &self.store.store
    }

    pub fn load_refs(&self) -> Map<String, Value> {
        self.refs.refs()
    }

    fn load_dirty(&self) -> BTreeSet<String> {
        self.refs.dirty()
    }

    fn set_dirty(&self, key: &str, dirty: bool) {
        let _g = self.lock.lock().unwrap();
        self.refs.set_dirty(key, dirty);
    }

    pub fn mark_dirty(&self, key: &str) {
        self.set_dirty(key, true);
    }

    pub fn seal(key: &MasterKey, mut payload: Map<String, Value>) -> Vec<u8> {
        payload.insert("saved_at".into(), json!(util::now()));
        let body = serde_json::to_vec(&Value::Object(payload)).unwrap();
        [MAGIC, key.key_id.as_bytes(), &key.seal(&body, AAD)].concat()
    }

    async fn replace_ref(&self, key: &str, r: &str) -> Result<()> {
        let old = {
            let _g = self.lock.lock().unwrap();
            self.refs.set(key, Some(r))?
        };
        self.set_dirty(key, false);
        if let Some(Value::String(old)) = old {
            if old != r {
                self.quiet_delete(&old).await;
            }
        }
        Ok(())
    }

    async fn quiet_delete(&self, r: &str) {
        if let Err(e) = self.adapter.delete(r).await {
            crate::log_warn!("Could not delete old catalog entry: {e}");
        }
    }

    pub fn needs_backup(m: &Manifest) -> bool {
        m.provider != "local"
    }

    pub async fn backup(&self, file_id: &str) -> Result<Option<String>> {
        let stored = self.store().get(file_id)?;
        let m = &stored.manifest;
        if !Self::needs_backup(m) {
            return Ok(None);
        }
        let key = if m.encrypted() { self.keyring.get(m.key_ref.as_deref())? } else { self.keyring.primary() };
        let thumb = self.thumbs.read(file_id).map(|b| json!(util::b64(&b))).unwrap_or(Value::Null);
        let mut payload = Map::new();
        payload.insert("v".into(), json!(1));
        payload.insert("file_id".into(), json!(file_id));
        payload.insert("manifest".into(), json!(m.to_json()));
        payload.insert("thumbnail".into(), thumb);
        payload.insert("created_at".into(), json!(stored.mtime));
        let blob = Self::seal(&key, payload);
        match self.adapter.put(blob.into()).await {
            Ok(r) => {
                self.replace_ref(file_id, &r).await?;
                Ok(Some(r))
            }
            Err(e) => {
                self.mark_dirty(file_id);
                Err(e)
            }
        }
    }

    fn table(&self, key: &str) -> Value {
        match key {
            FOLDERS_KEY => self.folders.export_value(),
            ALBUMS_KEY => self.albums.export_value(),
            PLAYLISTS_KEY => self.playlists.read().unwrap().as_ref().map(|p| p.export_value()).unwrap_or(json!({})),
            RECEIVE_KEY => self.receive.read().unwrap().as_ref().map(|r| r.export_value()).unwrap_or(json!({})),
            _ => self.activity.export(),
        }
    }

    fn table_empty(v: &Value) -> bool {
        match v {
            Value::Object(m) => m.is_empty(),
            Value::Array(a) => a.is_empty(),
            _ => true,
        }
    }

    /// Write a whole table as one entry, replacing the last one.
    pub async fn backup_table(&self, key: &str) -> Result<Option<String>> {
        let kind = table_kind(key).ok_or_else(|| Error::Invalid(format!("unknown table {key}")))?;
        let table = self.table(key);
        if Self::table_empty(&table) && !self.load_refs().contains_key(key) {
            self.set_dirty(key, false);
            return Ok(None);
        }
        let mut payload = Map::new();
        payload.insert("v".into(), json!(1));
        payload.insert("kind".into(), json!(kind));
        payload.insert(kind.into(), table);
        let blob = Self::seal(&self.keyring.primary(), payload);
        match self.adapter.put(blob.into()).await {
            Ok(r) => {
                self.replace_ref(key, &r).await?;
                Ok(Some(r))
            }
            Err(e) => {
                self.set_dirty(key, true);
                Err(e)
            }
        }
    }

    pub async fn remove(&self, file_id: &str) -> Result<()> {
        let r = {
            let _g = self.lock.lock().unwrap();
            self.refs.set(file_id, None)?
        };
        self.set_dirty(file_id, false);
        if let Some(Value::String(r)) = r {
            self.quiet_delete(&r).await;
        }
        Ok(())
    }

    pub fn pending(&self) -> Vec<String> {
        let refs = self.load_refs();
        let dirty = self.load_dirty();
        let mut out: Vec<String> = self
            .store()
            .items()
            .into_iter()
            .filter(|(id, s)| (!refs.contains_key(id) || dirty.contains(id)) && Self::needs_backup(&s.manifest))
            .map(|(id, _)| id)
            .collect();
        for (key, _) in TABLE_KEYS {
            if dirty.contains(key) || (!refs.contains_key(key) && !Self::table_empty(&self.table(key))) {
                out.push(key.to_string());
            }
        }
        out
    }

    pub fn status(&self) -> Value {
        let refs = self.load_refs();
        let pending = self.pending().into_iter().filter(|k| k != ACTIVITY_KEY).count();
        let backed_up = refs.keys().filter(|k| table_kind(k).is_none()).count();
        json!({"backed_up": backed_up, "pending": pending})
    }

    /// Back up anything not yet backed up (after a network failure, say).
    pub async fn sync(&self) -> usize {
        let mut done = 0;
        for key in self.pending() {
            let r = if table_kind(&key).is_some() { self.backup_table(&key).await } else { self.backup(&key).await };
            match r {
                Ok(_) => done += 1,
                Err(e) => crate::log_warn!("Catalog backup of {key} failed: {e}"),
            }
        }
        done
    }

    /// Open one entry: `(key id, payload)`.
    pub fn open_entry(&self, blob: &[u8]) -> std::result::Result<Map<String, Value>, &'static str> {
        if !blob.starts_with(MAGIC) || blob.len() < MAGIC.len() + 16 {
            return Err("unreadable");
        }
        let kid = String::from_utf8_lossy(&blob[MAGIC.len()..MAGIC.len() + 16]).to_string();
        let key = self.keyring.get(Some(&kid)).map_err(|_| "no_key")?;
        let body = key.open(&blob[MAGIC.len() + 16..], AAD).ok_or("unreadable")?;
        match serde_json::from_slice(&body) {
            Ok(Value::Object(m)) => Ok(m),
            _ => Err("unreadable"),
        }
    }

    /// Bring back every catalog entry this PC has a key for.
    pub async fn restore(&self) -> Result<RestoreReport> {
        self.restore_since(0).await
    }

    /// Only the entries written after `message` (a Discord message id), such
    /// as those another computer just added.
    pub async fn restore_since(&self, message: u64) -> Result<RestoreReport> {
        let mut report = RestoreReport::default();
        let mut refs = self.load_refs();
        let mut newest: HashMap<String, (f64, String, Map<String, Value>)> = HashMap::new();
        let mut tables: HashMap<&str, Vec<(f64, String, Map<String, Value>)>> = HashMap::new();
        for r in self.adapter.list_refs_since(message).await? {
            let blob = match self.adapter.get(&r).await {
                Ok(b) => b,
                Err(e) => {
                    crate::log_warn!("Skipping catalog entry {r}: {e}");
                    report.unreadable += 1;
                    continue;
                }
            };
            let payload = match self.open_entry(&blob) {
                Ok(p) => p,
                Err("no_key") => {
                    report.no_key += 1;
                    continue;
                }
                Err(_) => {
                    report.unreadable += 1;
                    continue;
                }
            };
            let saved = util::as_f64(payload.get("saved_at")).unwrap_or(0.0);
            if let Some(kind) = payload.get("kind").and_then(|k| k.as_str()) {
                if let Some((_, k)) = TABLE_KEYS.iter().find(|(_, k)| *k == kind) {
                    tables.entry(k).or_default().push((saved, r, payload));
                    continue;
                }
            }
            let Some(fid) = payload.get("file_id").and_then(|f| f.as_str()).map(|s| s.to_string()) else {
                report.unreadable += 1;
                continue;
            };
            if newest.get(&fid).is_some_and(|(s, _, _)| *s >= saved) {
                continue; // an older copy that could not be deleted
            }
            newest.insert(fid, (saved, r, payload));
        }

        let mut restore: Vec<(String, Manifest, f64)> = Vec::new();
        let mut thumbs: Vec<(String, Option<Vec<u8>>)> = Vec::new();
        for (fid, (_, r, payload)) in newest {
            if !util::is_id(&fid) {
                report.unreadable += 1;
                continue;
            }
            if self.store().exists(&fid) {
                report.already_here += 1;
                refs.entry(fid).or_insert(json!(r));
                continue;
            }
            let m = match Manifest::from_json(util::as_str(payload.get("manifest"))) {
                Ok(m) => m,
                Err(e) => {
                    crate::log_warn!("Skipping catalog entry for {fid}: {e}");
                    report.unreadable += 1;
                    continue;
                }
            };
            if m.encrypted() && m.file_uid != fid {
                report.unreadable += 1;
                continue;
            }
            let ts = util::as_f64(payload.get("created_at")).unwrap_or(0.0);
            let thumb = payload.get("thumbnail").and_then(|t| t.as_str()).and_then(|t| util::unb64(t).ok());
            restore.push((fid.clone(), m, ts));
            thumbs.push((fid.clone(), thumb));
            refs.insert(fid, json!(r));
        }
        // one transaction: a failure halfway leaves no half-restored library
        self.store().save_many(&restore)?;
        report.restored += restore.len();
        for (fid, thumb) in thumbs {
            if let Some(b) = thumb {
                self.thumbs.write_raw(&fid, &b);
            }
        }

        for (key, kind) in TABLE_KEYS {
            let Some(list) = tables.get(kind) else { continue };
            if list.is_empty() {
                continue;
            }
            let (_, r, payload) = list.iter().max_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal)).unwrap();
            match kind {
                "activity" => report.activity = list.iter().map(|(_, _, p)| self.activity.merge(p.get(kind).unwrap_or(&Value::Null))).sum(),
                "folders" => report.folders = self.folders.merge(payload.get(kind).unwrap_or(&Value::Null)),
                "playlists" => {
                    report.playlists = self.playlists.read().unwrap().as_ref().map(|p| p.merge(payload.get(kind).unwrap_or(&Value::Null))).unwrap_or(0)
                }
                "receive" => report.receive = self.receive.read().unwrap().as_ref().map(|r| r.merge(payload.get(kind).unwrap_or(&Value::Null))).unwrap_or(0),
                _ => report.albums = self.albums.merge(payload.get(kind).unwrap_or(&Value::Null)),
            }
            if kind != "activity" {
                refs.entry(key.to_string()).or_insert(json!(r));
            }
        }
        {
            let _g = self.lock.lock().unwrap();
            let have = self.load_refs();
            let add: Map<String, Value> = refs.into_iter().filter(|(k, v)| have.get(k) != Some(v)).collect();
            self.refs.set_many(&add)?;
        }
        Ok(report)
    }
}
